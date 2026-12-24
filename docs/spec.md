# lasr-rs specification

| | |
|---|---|
| Status | Draft 5, at the end of phase 1: draft 4 with the reference moved to lasR v0.23, the decisions since and what the packages of phase 1 built (appendix C) |
| Date | 2026-12-24 |
| Working name | `lasr-rs` (binary `lasr`) |
| Reference implementation | lasR, tag `v0.23`, commit `c16f7aa9` (2026-12-19), the head of `devel` that day |
| Reference for COPC writing | lasR, branch `copc-stack`, commit `4c33c16a` (2026-10-01), the head of lasR pull request 341 |
| Companion document | [plan.md](plan.md) |

"lasR" in this document always means the reference commit above. Paths such as
`src/LASRcore/Engine.cpp` refer to that commit. Drafts 1 to 4 followed `devel`
at `d106d8a4`; where lasR changed since, the text says what it did "until
v0.23" (appendix C).

The words MUST, SHOULD and MAY are used as in RFC 2119. Requirements carry an
identifier (for example **IO-5**) so that the plan and the tests can refer to
them. Appendix C lists what changed since draft 1.

## 1. Purpose and scope

lasr-rs is a rewrite of lasR's processing engine in Rust. It runs pipelines of
stages over collections of airborne lidar point clouds, in parallel, and writes
point clouds, rasters and vectors. It keeps lasR's pipeline model and JSON
format and replaces the implementation: LASlib, LASzip, GDAL, PROJ and OpenMP
are not used.

### 1.1 Goals

- **G1.** Run lasR-style pipelines over large collections in parallel with a
  memory use that the user can bound.
- **G2.** Treat COPC, EPT and remote LAS/LAZ (HTTPS and S3) as first-class
  inputs from the first release.
- **G3.** Build with `cargo build` on Linux, macOS and Windows with no system
  libraries. The only native code allowed is the TLS crypto provider.
- **G4.** Accept lasR's JSON pipeline format for the supported stages, so the
  existing R and Python front ends can target this engine later.
- **G5.** Produce the same results whatever the number of threads.
- **G6.** Report what a run did: time per stage, requests, bytes transferred,
  peak memory.

### 1.2 Out of scope for version 1

- R and Python bindings (section 13 keeps the door open).
- GeoPackage and any other SQLite-based format.
- Reprojection and datum transformations. One consequence: `write_vpc` is
  deferred, because a virtual point cloud file must give the footprint of
  every file in WGS 84 (OQ-12). Reading such files is in scope.
- Stages that run user code (`callback`, `aggregate`), the in-memory readers
  (R data frame, external pointer) and the Drawflow JSON dialect.
- PCD files, Google Cloud Storage and Azure Blob Storage (deferred, not
  rejected).
- Waveform data. Wave packets are dropped when a file is read, as in lasR.
- LAS 1.5 (D14), EPT datasets stored as `binary` or `zstandard`, and EPT
  hierarchies stored as gzip.
- AWS single sign-on, role assumption and web identity tokens (OQ-11).

### 1.3 Decisions taken

"User" marks a decision the project owner made on 2026-12-11. "Main session, on
the owner's delegation" marks one that the owner left to the session that
coordinates the work. "Proposed" marks a default that a later step must confirm
with evidence; the step is named.

| ID | Topic | Choice | Source |
|---|---|---|---|
| D1 | Scope | Rust engine and command line; no bindings in version 1 | User |
| D2 | License | GPL-3, as a port of lasR. Code may be translated directly from lasR and its vendored sources | User |
| D3 | First usable result | Rasters first: a surface or canopy model from tiles or a remote area; then terrain, trees, COPC writing | User |
| D4 | CRS | Metadata only in version 1 | User |
| D5 | Native code | Allowed only for the TLS crypto provider | User |
| D6 | GeoPackage | Not supported | User |
| D7 | Documents | Markdown in this repository | User |
| D8 | Pipeline format | lasR's JSON is accepted as is for supported stages | Confirmed by the corpus of phase 0 (`tests/corpus`, `tools/reference/check_keys.py`): the keys and value shapes of the 156 pipelines written by lasR are those of appendix B, once `processing.chunk` was added to EN-6; the 174 pipelines that lasR v0.23 writes for the corpus of P1-0 pass the same check |
| D9 | Coordinates in memory | Scaled 32-bit integers with a scale and offset per chunk | Confirmed by the phase 0 measurements (`docs/benchmarks.md`): half the memory for coordinates; raster cells computed from the stored integers take about half the time they take from `f64` columns; where that does not apply, converting each point costs 6 to 28 % |
| D10 | Vector output | GeoJSON first, FlatGeobuf second | Proposed; phase 4 |
| D11 | Remote back ends | HTTPS and S3 first | Confirmed by the phase 0 measurements (`docs/benchmarks.md`): `ureq` with rustls fetched the benchmark query on up to 64 connections without a throttling answer or a retry, and MinIO accepts ranged requests signed by the in-project signer |
| D12 | Hosting | `devakellc/lasr-rs` on GitHub, private | User |
| D13 | Root certificates | The list of trusted root certificates that the HTTP client bundles (`webpki-root-certs`, D20) is under CDLA-Permissive-2.0, a data license whose one condition is to ship its text with the data. It is allowed (QR-14), and every binary built with the `remote` feature ships its text with the other third-party notices | User, 2026-12-12 |
| D14 | LAS 1.5 | Refused in version 1 with a clear message (IO-22), as a decision on the scope of version 1. A reader could be tested: LAStools at the pinned commit writes LAS 1.5, LAS and LAZ (`las2las64 -set_version 1.5`: a 393-byte header, LAZ item `POINT14` version 4), and LASlib's `lasinfo` and PDAL 2.9 of the reference image read such files back; lasR reads them through LASlib (V20). Revisited after version 1 | User, 2026-12-12 |
| D15 | Unreadable read units | A read unit that a hierarchy lists and that cannot be read (not fetched after the retries of IO-9, not found locally, or not decoded) fails the run; `--allow-missing` skips it with a warning and lists it in the run report (IO-17). Narrowed since: what is not fetched after the retries of IO-9 ends the run (D149), and so do a signed link that expires (D154), a local file that cannot be read for a reason that may pass (D162), and an answer of a server that is no tile or index page at all (D163, D165, D171) | User, 2026-12-12 |
| D16 | GUID and file source ID of a written LAS file | A file whose points all come, as the plan knows, from one LAS, LAZ or COPC source file keeps that file's GUID and file source ID: the file of a by-file or query chunk that reads that file only, a merged file of a run over that file, the cells of a split by-file chunk. Every other file gets 0 for both: files written from an EPT dataset, whose tiles are many files, and merged, grid and per-chunk files that receive points of several files (with `keep_buffer`, a neighbour's buffer points count). lasR writes 0 in every file (V49). Answers OQ-16 | User, 2026-12-12 |
| D17 | The `liblas` copy of the WKT record | One WKT record per file: the source's `liblas` copy of the WKT record is dropped when a WKT record is written, and passed through otherwise (IO-23). lasR always keeps it (V50). Answers OQ-17 | User, 2026-12-12 |
| D18 | Bit 4 of the global encoding | Set only in a LAS 1.4 file that holds a WKT record, as the LAS specification says; since a WKT record makes the file LAS 1.4 (IO-25), every file with a WKT record has it. lasR sets it in LAS 1.2 files too (V51). Answers OQ-18. D65 refines it for formats 6 to 8, which have the bit without a CRS too | User, 2026-12-12 |
| D19 | EPSG table | An embedded table of EPSG codes and their WKT, from the `crs-definitions` crate (DM-40): version 0.6.0, CC0-1.0, no dependency, `no_std`; 6,184 codes from 2000 to 32766, each with a WKT string (WKT 1 for all but 195, which are WKT 2; 8 are empty) whose root gives the kind of the CRS; projected, geographic, geocentric and compound CRS, no vertical one. It gives a code its WKT and its kind, for `set_crs`, summaries, LAS writers and GeoTIFF keys. With its feature `wkt` alone (QR-12), a release binary that looks codes up grows by about 4.5 MB (measured: from 0.45 to 5.0 MB, stripped 0.34 to 4.89 MB); the default feature `proj4` would add 0.88 MB more (0.69 MB of strings). D4 holds: the table gives WKT text, never a transformation. Answers OQ-19 with option (iii) and OQ-3, brought forward to phase 1 (P1-1) | User, 2026-12-12 |
| D20 | Trusted roots | Server certificates are checked against the public roots of `webpki-root-certs` (the roots of `webpki-roots` as certificates, CDLA-Permissive-2.0, D13) plus the certificates of the bundles named by `SSL_CERT_FILE` and `AWS_CA_BUNDLE` (IO-16). One more crate, no native code. Answers OQ-24 with option (a) | User, 2026-12-12 |
| D21 | EPT probe tile | The probe tile of an EPT source, which gives its schema, point format, scale, offset and the records passed to its outputs (IO-38), is the tile with the lowest key, ordered by depth, then x, y, z, among those that hold points and can be opened. lasR takes the first tile with points in the key order of its hierarchy pages, breadth first (V60). No fixture tells the two apart: EPT forbids tiles that disagree. Answers OQ-20 with option (b) | User, 2026-12-21 |
| D22 | Reference implementation | lasR moves from `devel` at `d106d8a4` to the tag `v0.23` (`c16f7aa9`) at the start of phase 1, before any Rust code depends on the golden files (plan 2.2, P1-0). The corpus and the golden files follow it; appendix C lists what changed | User, 2026-12-21 |
| D23 | Circle queries at the catalog edge | A circle that crosses the catalog box keeps its centre and radius: its core region is the whole disc, `summarise` gives it the area of the whole disc, and a merged raster covers the box of the whole circle, masked with it; a circle whose disc holds the four corners of its box clipped to the catalog box is that box, a rectangle (DM-19, DM-27, DM-31, ST-3). This is lasR's rule since v0.23, so V16 is no longer a deviation. Answers OQ-25 with option (a) | User, 2026-12-21 |
| D24 | Reader filter `head n` | Supported on every kind of source, with the reading order of FX-16; an error at plan time on another stage. lasR ignores it on an EPT source and on other stages (V61). Answers OQ-26 with option (a) | User, 2026-12-21 |
| D25 | `summarise` metrics of a chunk without core points | One row per chunk whose area counts, in chunk order: 0 for a metric whose function is `count`, `null` for the others, as lasR since v0.23 (ST-3, EN-44, EN-46). Replaces the choice recorded in draft 4, no value for such a chunk, so V36 is no longer a deviation. Answers OQ-27 with option (a) | User, 2026-12-21 |
| D26 | Extra bytes that are not typed attributes | Descriptors of type 0 and 11 to 30, and bytes that no descriptor covers, are carried as opaque bytes and written back with their descriptors (DM-3, IO-23). lasR v0.23 drops them (V43). Answers OQ-28 with option (b) | User, 2026-12-21 |
| D27 | Codes of other authorities | Only a code whose authority is EPSG is the code of a CRS (DM-36): a WKT whose root carries `AUTHORITY["ESRI","102100"]` has no code, and `summarise` reports `epsg` 0. lasR reports the code of any authority, which it takes from GDAL's `GetAuthorityCode` (V62, `crs_wkt_esri_authority`: 102100) | User, 2026-12-21 |
| D28 | Size of a grid | lasr-rs does not refuse a grid of more than 2,147,483,647 cells, as lasR does since v0.23: the columns and the rows of a grid each fit in 32 bits (DM-28), and a raster is limited by the memory it needs and, later, by the raster store (DM-26, IO-57). V63 records the difference; no corpus case reaches the limit | User, 2026-12-21 |
| D29 | Part codes of a compound WKT | When a compound CRS read as a WKT carries on its root a code that the EPSG table has, has a horizontal and a vertical part, none of which carries a code of any authority, and its horizontal part is of the kind of the table's, its two parts take the codes of the parts of the table's WKT of that code (DM-36); otherwise no part code is taken. GDAL writes every compound code of the table so in WKT 2, EPSG:7415 for one: a code on the root, none on its parts, which the table gives as 28992 and 5709 (`crs_wkt2_compound_root_code`). Of GDAL's WKT 2 of the 277 compound codes, 266 keep their root code and read back with the table's part codes; 11 deprecated codes are replaced by their successors. Without this, `lasr info` would report no part codes for files that lasR writes from a compound code | User, 2026-12-21 |
| D30 | An empty WKT record beside key records | A WKT record that holds nothing but whitespace before its first NUL gives way to the next WKT record, then to the GeoTIFF key records: the CRS of the keys, written as those records in formats 0 to 5 (IO-26), the empty record not written (IO-23). lasR takes the empty record for the CRS, which then has neither code nor WKT, and copies it beside the keys (V64, `crs_wkt_empty_and_geotiff`). Answers OQ-29 with option (b) | User, 2026-12-21 |
| D31 | GeoTIFF keys of a compound WKT with a code on its root only | A raster whose CRS is a compound WKT whose parts take their codes from the EPSG table (D29) gets the GeoTIFF keys of those codes, the second form of IO-56 (28992 and 5709 for `crs_wkt2_compound_root_code`). GDAL, which lasR lets write the keys, finds no code on the parts and writes user-defined keys (V65). Answers OQ-30 with option (a) | User, 2026-12-21 |
| D32 | A WKT in an extended record beside key records | The WKT record is the CRS wherever it sits, in a variable-length or an extended record, before the GeoTIFF key records (DM-35). lasR v0.23 sets the CRS from key 3072, then from the WKT of an ordinary record, and reads a WKT in an extended record only when the CRS is not valid by then (`LASio.cpp`): with valid keys it takes the keys (V66, `crs_wkt_evlr_and_geotiff`) | User, 2026-12-21 |
| D33 | Bound of a request in time | Idle timeouts alone do not bound a request: a server that sends a byte now and then keeps it alive without limit (a byte every 29 s passes a read timeout of 30 s, and headers alone could take 22 days). Besides the three timeouts of IO-8, the headers of an answer must arrive within 30 s of the end of the request, and a body that receives fewer bytes than 1 KiB/s over a window of 60 s fails as a timeout, which IO-9 retries. Both are settings with those defaults (IO-8) | User, 2026-12-21 |
| D34 | Extra-bytes attributes whose name is taken | The first extra-bytes attribute of a name is read; a later one of the same name, one without a name, and one named as any canonical attribute or flag of DM-2, whether the point format of the file has it or not, is carried as opaque bytes with its descriptor and a warning (DM-3). lasR loses or overwrites values (V67). Answers OQ-32 with option (b), extended to the names a format lacks | User, 2026-12-22 |
| D35 | Scales that make no value | A header scale that is 0 or not finite, or an offset that is not finite, is an error that names the field (IO-24); an extra-bytes descriptor of type 1 to 10 with such a scale or offset is carried as opaque bytes with its descriptor and a warning (DM-3). lasR reads every value as the offset (V68). Answers OQ-33 with option (b) | User, 2026-12-22 |
| D36 | A point record length shorter than the format needs | When the size of the point data is exactly the point count times the length the format needs, the header field is taken to be wrong and the records are read at that length, with a warning that says so on the evidence of the size. Otherwise an error that names the length and the format (IO-24). The size cannot tell full records from shorter ones followed by stray bytes that make up the difference (100 records of 27 bytes and 100 stray bytes, or 140 records of 20 bytes counted as 100): those are read misaligned, as lasR reads them; no cheap check tells them apart, and the owner kept the rule knowing it. lasR reads at the format's length whatever the size: right when only the field is wrong, misaligned values and a failure partway when the records are short (V69). Answers OQ-34 with an option of its own | User, 2026-12-22 |
| D37 | LAS versions other than 1.0 to 1.5 | Refused, with a message that names the version, as LAS 1.5 is (IO-22). lasR warns and reads (V70). Answers OQ-35 with option (b) | User, 2026-12-22 |
| D38 | Extra-bytes descriptors in an ordinary and an extended record | Those of the variable-length records; those of extended records only when no variable-length record holds a whole descriptor, so that a file whose descriptors are in variable-length records costs no request for its extended records when it is opened (DM-3, IO-33). LASlib lets those of an extended record replace the others, and lasR shows its attribute (V71) | User, 2026-12-22 |
| D39 | Extra-bytes attributes that read as 0 | At most 16 typed attributes that the point records do not hold whole read as 0 (IO-24), so that the memory a read allocates stays bounded by what the file holds: 16 attributes of at most 8 bytes add at most 128 bytes a point. Without a limit, a file of 22 MB whose descriptors declared 13,640 such attributes made one read ask for 109 GB; the files of lasR issue 117 have one or two. Beyond 16 they are dropped, with one warning that names those read as 0 and counts those dropped. lasR has no such limit and keeps them all (V72) | User, 2026-12-22 |
| D40 | Rule of the limit of requests in flight | Rule E of OQ-37 (IO-6): the limit is capped at the rate measured in an interval in which requests waited, over twice the minimum rate of D33; it grows by probing, a raise by half being kept only when the bytes of the next interval in which requests waited rose by 10 %, else taken back and followed by a pause of five such intervals; an interval without demand is no baseline; and it is halved at most once in an interval. It replaces the rule of draft 1 (A), which after one wave of throttling answers stayed at 1 for the rest of the run, went to the ceiling on bursts whatever the link, and let 34 to 40 of 40 reads fail on slow links whose rate varies. What the choice rests on, as the owner was told: a comparison by its author, in a simulation of a link (a fluid model, not a measurement) on 15 cases, and two probes on the real scheduler at settings ten times faster than the defaults; its tables were printed again and match its summary; the independent reviewer had not checked the comparison yet; the constants still need a real server in phase 2b. The simpler alternative offered was D (the same cap, growth by half in each interval in which requests waited and nothing failed, one halving in an interval). Left to P2b-4b, with OQ-6: the margin of the cap (twice the minimum rate), the pause after a probe that brought nothing, the hold of 5 s, whether one halving in an interval is enough against a real server's throttling, whether the gain of a probe shows through the variation of a real link, and how S3 and others answer 64 connections. Building it raised OQ-38, which the comparison did not show. Answers OQ-37 with option (e). Replaced by D81 | User, 2026-12-22 |
| D41 | Extra bytes in LASzip items of version 1 | Refused when the file is opened, with an error that names the cause and that `laszip` decompresses the file (IO-29). `laz` 0.14.0 decodes them with the code of version 2: from the third point on every value was wrong, coordinates included, and a read of ten points gave them without an error. The owner was told that lasR reads these files, that PDAL 2.9 gives wrong values too, and that they date from LASzip 1.x, before about 2011, and should be rare. No decoder of our own (V74) | User, 2026-12-22 |
| D42 | A LAZ count that ends within a chunk | The count of the header is read, whatever the point format, with a warning when whole chunks lie beyond it (IO-24). The owner was told that lasR and LASzip fail on such a file of formats 0 to 5, confirmed on 28 files, and read it for formats 6 to 10, that lasR reads the count of an uncompressed file, and that PDAL reads the count (V73) | User, 2026-12-22 |
| D43 | A LAZ count that its bytes cannot hold | A file is refused when one of its units counts more than 4,096 points per byte of its compressed points (IO-29). The owner was told that the densest files `laszip` wrote in the review held 500 to 665 identical points a byte, that the models of LASzip cap it near 1,900, and that this is a sanity check on the count, not a bound on memory, which IO-29 bounds otherwise; and chose 4,096 over the 2,048 of the review, as twice that cap, so that an error in the estimate cannot refuse a valid file | User, 2026-12-22 |
| D44 | LAZ files without a usable chunk table | Streamed through a sequential cursor, in one pass with the memory of one batch, built in phase 2a with the engine's reading (P2a-4). The owner was told that such a file decodes only from its start, so that until then each read of a range decodes it from the first point and fetches its bytes again (IO-29): reading the last 10 of 59.6 million points took 12.7 s, and 4.7 GB before the memory of a read was bounded in P1-3 | User, 2026-12-22 |
| D45 | Allocations out of proportion to the input | A finding of fuzzing of the highest priority, as a crash is, now that the fuzz targets check it: the bound is in QR-8. The review of the targets had shown that nothing did: without the limit of D39 they ran clean, since libFuzzer stopped only at a single allocation above 256 MB. The owner kept the sentence knowing that the reviewer measured at most 6 to 9 times the input over some 22,500 files, and that the number comes from the measurements of this work package (appendix C). A parser gets its fuzz target with the package that adds it | User, 2026-12-22 |
| D46 | License of `libfuzzer-sys` | NCSA is allowed for this crate alone, by an exception in `deny.toml`, and not among the licenses allowed everywhere: a dependency of the product under NCSA is still refused (QR-14). The crate, which only the fuzz targets link, declares `(MIT OR Apache-2.0) AND NCSA`; the sources of libFuzzer it holds say `Apache-2.0 WITH LLVM-exception` | User, 2026-12-22 |
| D47 | LASzip items labelled version 2 that LASzip and `laz` do not both have | A WAVEPACKET13 (formats 4 and 5) of version 2 is read; the items of formats 6 to 10 of version 2, of LASzip's prototype, stay refused (IO-29, V75). The owner was told that `laz` labels its wave packets 2 by default, though the data are those of LASzip's version 1; that programs built on it therefore write such files, among them the Rust `las` crate and laspy with its lazrs backend (their sources read, not run); that LASzip and lasR refuse them ("WAVEPACKET13 has version > 1"); that lasr-rs decoded nine files that the compressor of `laz` wrote, of both formats and three kinds of data, with and without extra bytes, to the values of their source; and that with that label alone changed to 1, `laszip` gave back the source records of all nine byte for byte. Answers the question that P1-3 raised with its option (b), against the recommendation of its author to refuse both (V76) | User, 2026-12-22 |
| D48 | Extra bytes of a LAZ file | A LAZ file whose points carry more than 4,096 extra bytes, described or not, is refused when it is opened (IO-29). The owner was told that the decoder builds its models for every extra byte, selected or not, for each chunk on each thread: about 2.4 KB an extra byte for formats 0 to 5 and four times that for formats 6 to 10 with four scanner channels, so 9 and 39 MB for 4,096 extra bytes, 139 and 558 MB for 60,000; that a valid file of 4.8 MB with 60,000 took 583 MB on 1 thread, 4.5 GB on 8 and 8.8 GB on 16; that typical files carry under 100, no survey of real files having been made; and that LASzip and lasR accept any record length (V77). 4,096 was chosen over 1,024, which would also refuse plausible files, such as one with 512 floating-point values a point | User, 2026-12-22 |
| D49 | Rule E merged, the rule settled next | The second review showed on the real scheduler that the rule of D40 falls to one request at a time in ordinary use (OQ-38). P1-5 part 2 is merged with rule E as built, its flaw stated in IO-6; the rule is settled next, in a pull request of its own (P1-5c), which compares F, G and a simpler rule without probing on the real scheduler as well as in the simulation; the owner decides with that table. Nothing reads remote catalogs before it is settled | User, 2026-12-22 |
| D50 | S3 credentials that are set up and do not work | A source of IO-19 that is set up and cannot be used is an error that names it, every time, never a step to the next source and never an unsigned request: requests would go out as another identity, or as nobody, and fail with a 403 that says nothing of the cause. The cases: one key without the other, a named profile that does not exist, a damaged shared file, a container endpoint that fails, an EC2 instance whose metadata service gives a token and then no credentials. The metadata service, which nothing sets up, is a source from the moment it gives a token. The owner was told that the AWS command line and the AWS SDK for Go stop in most of these cases and GDAL 3.8.4, the version lasR uses, reads on in several, that none of the three sends unsigned requests in the last two (the table in appendix C, from the review of P1-6), and that lasr-rs itself had one place that did, which this rule removed. It is stricter than all three where a file that a variable names is missing | User, 2026-12-22 |
| D51 | Static keys of a profile beside settings that version 1 does not support | Complete keys are used beside single sign-on (`sso_*`), `credential_process` and `login_session`, with a warning that names what was passed over; a profile with `role_arn` is refused by name whatever keys it holds, since its keys are those that take the role and not the identity meant (IO-20). The owner was told that GDAL 3.8.4 takes the keys in all four cases, so that lasR reads with such profiles today and the refusal of a role is a deviation (V82), and that the AWS command line uses a role or single sign-on before the keys. "Complete" is both keys in one file, the credentials file first; the AWS command line puts the keys of the config file after `credential_process`, and lasr-rs, which has no such process to run, makes no difference between the files. Answers OQ-40 with option (b) | User, 2026-12-22 |
| D52 | An endpoint named in the profile | It is read when no environment variable gives one: the `endpoint_url` for `s3` in the section that `services` names, then the profile's own `endpoint_url`, as the AWS command line does. A `services` section that is named and missing is an error, and the profile's `ignore_configured_endpoint_urls` is honoured, unless the variable `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS` is set and says otherwise, as for that command line. Any value of a variable that names an endpoint keeps the profile's out, `AWS_S3_ENDPOINT=s3.amazonaws.com` included. In one case lasr-rs differs from the command line on purpose: a variable that gives an endpoint is used even when the profile sets `ignore_configured_endpoint_urls`, since a variable is said for this run, and a run whose variables settle the region and the endpoint does not read the shared files. The owner was told that GDAL ignores the setting, which would send requests signed with the keys of another store to AWS itself (V83). Answers OQ-41 with option (b) | User, 2026-12-22 |
| D53 | How a bucket is named at a custom endpoint | Each variable as its origin does: `AWS_S3_ENDPOINT` puts the bucket in the host name, as GDAL does, except for names with dots; `AWS_ENDPOINT_URL` and `AWS_ENDPOINT_URL_S3` put it in the path, as the AWS command line does (not every SDK: the default that the SDK for Go documents is the host name). `AWS_VIRTUAL_HOSTING` overrides both. An endpoint read from a profile (D52) is a setting of AWS and follows its variables: the path. Answers OQ-42 with option (a) | User, 2026-12-22 |
| D54 | The shared files in a run whose requests are not signed | With `AWS_NO_SIGN_REQUEST` they are read all the same, for the region and the endpoint, so that an endpoint named in the profile (D52) is honoured for unsigned requests too. The owner was told the cost, that a damaged file stops even an unsigned run unless a region is set and endpoints are ignored or given (IO-19); that the AWS command line behaves the same way with `--no-sign-request` (the reviewer of P1-6 ran it); and the alternative, to pass over the files, so that unsigned requests always go to AWS, which can reach another owner's public bucket of the same name | User, 2026-12-22 |
| D55 | A `.lax` index that is damaged or does not fit its file | Ignored, with a warning that names it and says why, and the file is decoded whole (IO-48). The owner was told what lasR does with one (V86): it fails the run, hangs on an index whose intervals run far past the end of the points (reproduced by the reviewer of P1-10), or silently returns too few points (0, or 741 of 1,522, with a mismatched or shifted index); and that with this rule the result is right and only time is lost. What an index means that the points show to be wrong during a read is OQ-44, answered by D191. Answers OQ-43 with option (a) | User, 2026-12-22 |
| D60 | Names of extra-bytes attributes longer than 32 bytes | Cut to 31 bytes at most, at a character, with a warning; two attributes whose names become the same are an error at plan time, and so are two of one name without a cut (IO-23). The owner was told that lasR cuts silently, even into duplicates (V90). Answers OQ-46 with option (a) | User, 2026-12-22 |
| D61 | More points than a version below LAS 1.4 counts | With no version asked for, the plan picks LAS 1.4 when the catalog shows that a file of formats 0 to 5 may receive more than 4,294,967,295 points (IO-25); built in P2a-7, where the catalog is known. The error when such a point is written stays, as the last guard. The owner was told that without it the run fails after its work is done. Answers OQ-47 with option (b) | User, 2026-12-22 |
| D62 | A compound CRS without a vertical code below LAS 1.4 | With `version` below 4, the horizontal code is written as GeoTIFF keys, with a warning that the vertical part is not (IO-25). The owner was told that lasR writes the whole WKT into the LAS 1.2 file, where PDAL reads no CRS (V59). Answers OQ-48 with option (a) | User, 2026-12-22 |
| D63 | Points with some of `R`, `G` and `B` | Any of them asks for a format with colours, the others written 0 (IO-25). The owner was told that in lasR only `R` does, so that `G` and `B` alone are lost (V92). Answers OQ-49 with option (a) | User, 2026-12-22 |
| D64 | The version of a file of extra-bytes attributes | LAS 1.4 when no version is asked for (IO-25), as for a WKT (V59). The owner was told that the standard defines extra bytes only in LAS 1.4, that PDAL 2.9 shows no extra-bytes attribute in an older file (none in the 20 that the review made), and that lasR, which writes LAS 1.2, and LAStools read them in older files by convention. A version below 1.4 that is asked for is written, with a warning that some programs will not show the attributes (V93) | User, 2026-12-22 |
| D65 | Bit 4 of the global encoding in formats 6 to 8 | Set in every file of these formats, also one without a CRS (IO-26); in formats 0 to 5 as D18 has it, only with a WKT record. The owner was told that the standard calls 0 an error for these formats, that PDAL sets the bit and warns when it is 0, that lasR leaves it 0 (V95), that no program of the image minds 1, and that this refines D18. Answers OQ-85 with option (b) | User, 2026-12-22 |
| D66 | Unused scale and offset slots of an extra-bytes descriptor | 1 for scales and 0 for offsets, as lasR writes them (IO-23). The owner was told that the standard says 0, as PDAL writes, and that every reader reads both alike. Answers OQ-86 with option (a) | User, 2026-12-22 |
| D67 | The GPS time bit in LAS 1.0 and 1.1 files | Set when the source has it, as lasR and `las2las` do, although the standard has no such field before LAS 1.2 (IO-26). The owner was told that `lasinfo` warns when it is missing. Answers OQ-87 with option (a) | User, 2026-12-22 |
| D68 | Bit 3 of the global encoding, synthetic return numbers | Kept when all points of the written file come from one source, as D16 keeps its GUID, in LAS 1.2 to 1.4, whose standard has it; 0 otherwise (IO-26, DM-8). The owner was told that lasR drops it (V96) and that `las2las` and `laszip` keep it. Answers OQ-88 with option (b) | User, 2026-12-22 |
| D70 | Forms of the CRS in a VPC | `proj:wkt2`, else `proj:epsg`, as in lasR, else `proj:code` when its authority is EPSG; `proj:projjson` is not read, with a warning (IO-46). The owner was told that lasR reads the first two; that version 2 of the projection extension of STAC replaces `proj:epsg` by `proj:code`, which lasR does not read, so that the CRS would be empty until the file is opened; and that the author and the reviewer recommended this. Answers OQ-50 with option (b), but for the WKT that cannot be read beside a code, which was not asked | User, 2026-12-22 |
| D71 | Bounds that are none | A source with points whose bounds are inside out or not finite, in the header of a file or in the `proj:bbox` of a VPC, stops the run with an error that names it, before any point is read (IO-44, V104). A feature that counts no point is not checked. The owner was told that lasR reads 0 points from such a file with a warning, or all of them with an area of 0, and leaves such a feature out silently (110 of 234 points). Answers OQ-51 with option (a) | User, 2026-12-22 |
| D72 | A VPC feature that counts 0 points | Its file is opened when the catalog is built, and the feature is left out, with the warning of IO-44, only when the header counts 0 too. The owner was told that lasR keeps such a feature and reads the points its file has, that the count may be stale, and that PDAL writes an empty file with a box of zeros, which would stretch the catalog to the origin. Answers OQ-52 with option (c) | User, 2026-12-22 |
| D73 | One file reached twice | The run is refused with an error that gives both names, whatever they are: a directory and a file in it, a relative and an absolute path, a link (IO-43, V106). The owner was told that lasR reads the file twice, every point counting double, and that two spellings of one file gave 452 points for a file of 113. The author recommended to read twice with a warning, the reviewer to refuse, since double points corrupt counts and densities and are hardly ever wanted | User, 2026-12-22 |
| D74 | Bytes of remote headers | Dropped once the catalog has what it needs of a file, at one more request when the points of the file are read (IO-11); in phase 2a the planner hands the parsed header to the reader of the points, which removes that request. The owner was told that, kept for the run, the first 64 KiB of 10,000 remote files would hold 655 MB, and that 30,000 files that sent 1.97 GB grew the process by about 194 MB as built. Answers OQ-72 with options (a), then (c) | User, 2026-12-22 |
| D75 | A WKT longer than GDAL reads | A WKT of more than 100,000 bytes is kept as text and not parsed, with a warning: the CRS has its text and no code, kind or unit, as one that cannot be parsed (DM-36), and a writer gets the text back (IO-26). The rule holds for every WKT that is read: a record of a LAS file, the `srs` of an EPT dataset, a VPC. A hostile WKT costs the parser about 62 times its text, and in an extended record it has no limit of length: 1 GB of WKT would ask for about 60 GB. The alternatives were to refuse the file and to leave it as it was. The owner first set 65,535 bytes, what an ordinary record can hold. The work then showed that GDAL, and so lasR, reads the codes of a WKT of up to 100,000 bytes and keeps a longer one as text; the owner took that limit the same day, so that the codes are those of lasR at every length. A hostile WKT then costs about 6 MB instead of 4, and no real WKT, which takes a few kilobytes, is known between the two sizes. Answers OQ-56 with option (b) | User, 2026-12-22 |
| D80 | When a failure halves the limit | A 503 or 429, a timeout, a lost connection, and now a 500, 502 or 504 and a connection that cannot be opened too, halve the limit of requests in flight only when such failures are more than one in twenty of the requests that ended in the last three intervals; at most once in an interval, as before (IO-6). With fewer than 20 answers in that time a single failure still halves it. It replaces the halving on every single 503, timeout or lost connection. What the choice rests on, as the owner was told: 3,000 tiles with 1 request in 100 refused take 32 s instead of 94 to 160 s, measured by the author and by the reviewer; where it does harm, a simulated server that shuts out clients that ignore refusals lost 470 to 990 of 5,000 reads against none (measured later on the scheduler, once each: 364 with this halving and 340 with the one before, so that both lose there), and with `--allow-missing` 30 broken objects among 3,000 small reads took 125 s instead of 35 s; everything was tested on a local server, and how S3 reacts is unknown. The number is a first setting, tested on a real server in phase 2b before the first release (P2b-4b, OQ-6), with two refinements of the reviewer. The other options were to halve on every failure as before, and to forgive only lost connections and timeouts while every 503 halves. Answers the first part of OQ-38 | User, 2026-12-22 |
| D81 | Rule of the limit of requests in flight, again | Rule H-4w of P1-5c, in place of rule E (D40): no trial raises. The limit is raised by half at the end of an interval in which requests waited when a request started since the last raise has shown that the raise did no harm, and not while a quarter of the requests in flight are bodies that starve; a raise after which requests fail is taken back; the limit is taken down to what the bodies in flight receive, in shares of twice the minimum rate; `docs/benchmarks.md`, P1-5c, states it as compared, and IO-6 as built. What the choice rests on, as the owner was told: rule E had to go; the author leaned to H-4w by a small margin and the reviewer was about 65 % sure of it over G'w; H-4w stays low where headers take more than 15 s or a server gives each request under 2 KiB/s, and has bodies cut where small reads share a slow link with large ones; G'w starts more slowly, is held by a stalled body and by links that stop for seconds; changing between them later is cheap, both needing the same groundwork; neither has run against a real server. Answers the second part of OQ-38 | User, 2026-12-22 |
| D83 | How much of a COPC hierarchy is checked | Every page, always, as lasR: the first read of a file loads and checks the whole hierarchy, once, kept for the run (IO-33, IO-34, EN-14). The owner was told that lasr-rs as first built read only the pages a query needs and could not see a node that the hierarchy leaves out: a rectangle that holds 332 points returned 282 with no error and no warning, and 148 of 149 such defects went unseen; that lasR returns all 332, because it reads the whole hierarchy, compares its total with the header's count, and reads the file whole on a mismatch; that this takes microseconds to half a second for a local file (1 million nodes) and, for a remote file, the whole hierarchy once a run at 32 bytes a node, about 1.6 MB for 50,000 nodes and 160 MB for 5 million, also for a small query; and that a limit can be added later if remote files with millions of nodes come up. The other options were every page for local files only, and only the pages a query needs. Answers OQ-60 | User, 2026-12-22 |
| D84 | A damaged COPC hierarchy | On a local file a warning, and the file is read as plain LAZ, as lasR does; on a remote file an error that names the damage, so that nobody downloads a whole file unasked. Built with the planner (P2a-3); the reader reports the damage as an error of its own kind (IO-34, V115). The owner was told that lasR warns, drops the hierarchy and reads the file whole, which gives the right points, and that a bad LAX index is ignored with a warning. Answers OQ-59 with option (c) | User, 2026-12-22 |
| D85 | The cubes of COPC nodes when nodes are chosen | Each is widened by one coordinate step of the file (IO-34, V114). The owner was told that PDAL assigns a point to its node before it rounds the coordinates; that without the step lasR and PDAL both return 371 of 439 points in one rectangle of a file that PDAL wrote; and that in 9,000 test queries the widening caused no harm. That the step into which the points are read counts as well (DM-23) corrects a defect; since D136, which tests points on the coordinates of the file, that part is a margin | User, 2026-12-22 |
| D86 | Points of a COPC node outside its cube | A query of a region that left nodes out is an error, since it may have missed points; a read of the whole file, or a query that left nothing out, gives a warning (IO-34, V116). The owner was told that on a file with two nodes swapped lasR and PDAL return 40 of 47 points in silence, and that a read of the whole file loses nothing | User, 2026-12-22 |
| D87 | The largest COPC hierarchy that is read | 256 MiB of pages, without a setting for now (IO-34). The owner was told that this is 8.4 million nodes, roughly 84 billion points; that at that size the first query takes about 8 s and about 1.2 GB of memory, where a million nodes take half a second; and that a larger file gets an error that says it is too large, a local one then being read whole as plain LAZ and a remote one refused, as for a damaged hierarchy (D84). The other options were 64 MiB, and 256 MiB with a setting | User, 2026-12-22 |
| D90 | Tiles of other attributes | A tile of an EPT dataset whose attributes differ from the probe tile's is refused, as a unit that cannot be read (IO-40, V125). The owner was told that lasR fills what is missing with 0. Answers OQ-62 with option (a) | User, 2026-12-22 |
| D91 | Hierarchy pages with an entry that makes no sense | The page cannot be read: the run fails, or skips it with a warning under `--allow-missing` (IO-39, V123). This covers a count below −1, a key given twice, an entry that does not lie below the page's own node, and a page that leaves out its own node, the root page excepted. The owner was told that lasR and PDAL pass over such entries in silence and lose points, 1,648 of 3,002 in one case. Answers OQ-63 with option (a) | User, 2026-12-22 |
| D92 | Half a step around a region | A region is grown by half a step of the scale before the tiles of an EPT dataset are chosen (IO-40; D131 makes it a full step). The owner was told that without it 34 to 156 of 3,000 test queries lost points on data whose writer rounds after choosing the tile, and that it costs 0.2 to 3 % more tiles. Answers OQ-64 with option (a) | User, 2026-12-22 |
| D93 | A server failure while the probe tile is looked for | One that persists after the retries is an error, also with `--allow-missing` (IO-38), so that the schema and the scales never depend on the state of the server. The owner was told that lasR tries the next tile | User, 2026-12-22 |
| D94 | Bounds of an EPT dataset that are not a cube | The dataset is refused (IO-37, V126). The owner was told that lasR and PDAL read it whole but lose points in region queries, PDAL giving 6 of 435 | User, 2026-12-22 |
| D95 | An `ept.json` without `points` | Accepted, with the count not known (IO-42), as lasR and PDAL do | User, 2026-12-22 |
| D96 | A metadata service that a variable names | When `AWS_EC2_METADATA_SERVICE_ENDPOINT` is set and nothing there gives a token, the source is set up and does not work (D50): an error, which names the two ways out, `AWS_NO_SIGN_REQUEST=YES` for public buckets and `AWS_EC2_METADATA_DISABLED=true`. `AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE`, which only chooses IPv4 or IPv6, does not set the source up. The owner was told that the AWS command line, run by the reviewer of P1-6 with the variable naming a server that answers 404 and then a port where nothing listens, sends no request to S3 and ends with "Unable to locate credentials", and the view of the implementer, that the variable only says where a service would be. Answers OQ-65 with option (b) | User, 2026-12-22 |
| D97 | The S3 server of the interoperability job | Silo (`pgsty/silo`), the maintained fork of MinIO, pinned by digest in one variable of the job. The plan named MinIO, whose repository is archived and whose image is gone from Docker Hub (both checked on 2026-12-22). The owner was told that none of the candidates had been run, and chose among the fork, the frozen `bitnamilegacy/minio`, `versity/versitygw`, and the fork and the gateway both; RustFS (young) and MinIO built from its archived source in every run (slow) were named as not offered. Answers OQ-66 with option (a) | User, 2026-12-22 |
| D98 | A region that is set and is not the bucket's | The region that the bucket reports wins, for that bucket, with one warning that names both, at AWS S3 itself only and never at a custom endpoint, where the region that is set holds and a refusal for it is an error. The owner was told that S3 refuses such a request and reports the bucket's region, and that GDAL, and so lasR, follows the report and reads the bucket. Answers OQ-67 with option (b) | User, 2026-12-22 |
| D100 | Where the code of `lasr info` is | In `lasr-engine` (`lasr_engine::info`), which makes the text and the JSON; `lasr-cli` parses the command line, prints and gives the exit status. Section 3 did not say. The owner was told that `lasr-cli` may depend on `lasr-engine` alone (AR-1); QR-12 gives it no JSON either | User, 2026-12-22 |
| D101 | Exit status of `lasr info` when a source cannot be read | 1; 2 is kept for mistakes in the command line itself, so that a script can tell its own mistake from a bad file (CL-1). The owner was told that CL-1, read literally, gave 2. `lasr run` gives 2 for the same missing file, a refusal at plan time (EN-10). Answers OQ-69 with option (a) | User, 2026-12-22 |
| D102 | Stream of the text of `lasr info` and `lasr version` | Standard output, so that `lasr info x \| less` works; the first sentence of CL-2, by which only JSON went there, is reworded. Answers OQ-70 with option (a) | User, 2026-12-22 |
| D103 | A file whose header counts extended records that it does not hold | An error of `lasr info`, exit status 1, with nothing printed of the file. The owner was told of the alternative, to print what could be listed with a warning, from which a script could not tell that the list is short. Answers OQ-71 with option (a) | User, 2026-12-22 |
| D104 | One file of several that `lasr info` cannot read | The readable sources are printed, every unreadable one is named on standard error, and the exit status is 1; with `--json` the object also lists what could not be read, so that a script that ignores the status still sees it (CL-4). The owner was told that a run fails on the first bad file, as `info` did when built, that one bad file then hides the report on thousands of good ones, and that this needs the catalog to go on past a failure: it is built in the second half of P1-11 | User, 2026-12-22 |
| D105 | Base of the hrefs of a redirected VPC | The URL the user gave, not the one that answered (IO-41), so that a signed or mirrored address never becomes the base of other files; when a file of a redirected VPC is not found, the error says that the VPC was redirected. The owner was told that a host that redirects every request works, that one that redirects the VPC alone to a mirror fails with a clear error, and that by the rule of the web the mirror would be asked with a signature made for the VPC alone, or with none. Answers OQ-73 with option (a) | User, 2026-12-22 |
| D106 | S3 locations in a VPC | An `s3://` href is followed only when the VPC is a file of this machine or was itself read from S3; in one read over HTTP or HTTPS it is refused, with a message that says to download the VPC first (IO-46). The owner was told that such a file would be requested with the user's own credentials from a bucket chosen by whoever wrote the VPC, and that the secret key is never sent but the owner of the bucket could learn which access key and account asked. The other options were to follow it always, or only when an option asks for it. Answers OQ-74 | User, 2026-12-22 |
| D107 | Names in a VPC read over HTTP | An `href` is an address in which the characters that no address can hold, and `#`, are encoded (IO-46). The owner was told that `%20` still means a space and `?` starts a query string, so that signed addresses of tiles work, and that a name that holds `?`, or something like `%20` literally, is misread and normally ends as not found. The review confirmed that lasR writes names as they are and reads its own VPC back, and that PDAL 2.9, given `tile#1.las`, asked for `/tile` and returned the 50 points of that other file; PDAL's `wrench` was read and not run. The other options were to encode everything, and to take the address exactly as written. Answers OQ-54 for a VPC read over HTTP with option (c) | User, 2026-12-22 |
| D108 | Limit of the search for the probe tile | It stops after 16 tiles in a row that cannot be read, and opening the dataset fails with their cause (IO-38, V139). The owner was told that with 3,000 tiles and none readable opening sent 3,002 requests before its error, which on a large dataset behind an expired signature could take hours; that a dataset with a few missing tiles still opens; that lasR tries every tile; and that the number 16 was the coordinator's proposal, the reviewer having asked for some limit. The other options were to end the search at once on 401 or 403, which fails on buckets that answer 403 for a missing object, and no limit | User, 2026-12-22 |
| D109 | The longest file of each kind that is read whole | `ept.json` 16 MiB, where real ones hold 1 to 3 KB; a page of an EPT hierarchy 32 MiB, about 1.5 million tiles; an EPT tile 64 MiB, a setting, where the largest of 77 seen holds 0.4 MB; a remote `.vpc` 512 MiB, a setting, about 190,000 tiles like those of `bcts`; a local `.vpc` 2 GiB (IO-15, V138). The owner was told that lasR has no maximum; that a server that sends without end filled the memory of the machine in two reviews; that up to 64 tiles can arrive at once; that parsing a VPC of very small entries takes 4.7 times the size of the file in memory; that a file over the limit gives an error that names the limit; and that very large remote catalogs then need the setting raised. This is the set of the reviewer; the author's, 512 MiB for a tile, 128 MiB for a page, 1 GiB and 4 GiB for a remote and a local `.vpc`, was the other. Answers OQ-89 with an option of its own | User, 2026-12-22 |
| D110 | Start of phase 2a | Work packages P2a-1 (the pipeline model and its JSON) and P2a-2 (conditions, reader flags and metrics) start before phase 1 has exited, because they need nothing that phase 1 still has open; the rest of phase 2a waits for the exit of phase 1 (plan, section 6). The lasR pin stays at `v0.23`, `c16f7aa9`: checked for this phase start, upstream has three commits past it, `8a9e03a3`, `c2440bfa` ("Fix #381") and `8ae28eb2`, which touch only `src/LASRstages/callback.cpp`, `callback.h` and tests, the stage of R and Python code that lasr-rs does not have | User, 2026-12-22 |
| D111 | A stage object used twice | Accepted, and run as in lasR: two stages may have one `uid`, and each gives its own element of the result, in pipeline order (EN-2, EN-9). It is an error only when a stage refers to a `uid` that two stages have, which phase 3a checks with the connections. The owner was told that lasR's R package writes both stages with one `uid` and runs them (`summarise_twice`: 30 points, then 12), that EN-2 made it an error, and that no stage of phase 2 refers to another; the other options were a warning each time and the error | User, 2026-12-22 |
| D112 | A `filter` or an `output` on a stage that uses neither | A condition in the `filter` is an error before anything is read; an `output` is passed over with a warning (EN-8, V144). The owner was told that lasR ignores the filter without a word, so that the stage changes every point, and lists an output file that it never wrote; that the author would warn in both cases and the reviewer would stop on the filter; and that no builder of lasR writes either. Answers OQ-79 | User, 2026-12-22 |
| D113 | A reader whose lists of queries are empty or differ in length | An error (EN-50, V141). The owner was told that lasR reads the whole catalog for the first, and past the end of the shorter list for the second. Answers OQ-76 with option (a) | User, 2026-12-22 |
| D114 | `set_crs` with neither a code nor a WKT | An error (EN-50, V142); a way to remove a CRS on purpose can be added when somebody asks. The owner was told that lasR removes the CRS. Answers OQ-77 with option (a) | User, 2026-12-22 |
| D115 | One metric given twice to `summarise` | One array, with the values of the metric (V145). The owner was told that lasR returns `null` for it. Answers OQ-78 with option (a) | User, 2026-12-22 |
| D116 | Values of a pipeline without meaning | An `ncores` of 0 is every thread available, as in lasR (EN-6); the other values and forms of OQ-75, those that lasR's builders write and those that only a document written by hand holds, are errors before anything is read, which name the stage and the key (EN-50, V140, V143). The owner was told what lasR does, seen in pipelines made with its R functions: `ncores` 0 gives the same results; an extra attribute with a scale of 0 loses every value; a stop box inside out stops nearly every chunk; `write_las("")` writes a file named `.txt`; a negative buffer kept 200 of 242 points in one test; bins of width 0; a default value too large for its type; and, by hand only, an unknown `strategy`, a `version` of 2.9 and text after the end; and that some pipelines which lasR runs, with lost points or useless output, are then refused. The other options were to refuse `ncores` 0 too, to do as lasR in all, and lasR's reading with a warning. A radius of 0 or less and a rectangle inside out, which OQ-75 lists too, were not named in that question; the owner was told on the same day that they follow it, as errors, and did not object. Answers OQ-75 with option (a) for both kinds | User, 2026-12-22 |
| D120 | Extra-bytes attributes named as an alias | An extra-bytes attribute named as an alias of appendix A (`z`, `intensity`, `class`) keeps its type and its values and is carried under the generated name `extrabytes_<k>`, with a warning that says where it went, so that no alias is ambiguous and the values can be used in conditions and metrics under that name (DM-3). The owner was told that in lasR the alias always means the built-in attribute: an extra byte `z` of 7 gives a `z_max` of 119.709, which is Z's (V155). Two consequences that follow from D34 and DM-3 are built with it: a written file calls the attribute by its own name, as D34 writes the attributes it carries with their descriptors; and an attribute of opaque bytes named as an alias takes such a name too. Answers OQ-36 with option (c) | User, 2026-12-22 |
| D121 | Values that are not numbers in conditions | No comparison is true for a value that is not a number, so `Height > 2` drops a point without a height. This holds for every operator of FX-1, `!=`, `%in%`, `%out%`, `%between%` and `%outside%` included. The owner was told that lasR keeps such points, that the author and the independent reviewer both recommended this, and that the results then differ from lasR's for such data, as a deviation says (V158). Answers OQ-81 | User, 2026-12-22 |
| D122 | `-keep_every_nth` in octree sources | `-keep_every_nth N` counts within each COPC node or EPT tile, from its own start; a unit with fewer than N points keeps none (FX-8). The owner was told that the result then does not depend on which other units were read, or in what order; that the reviewer only read lasR's code here, and ran nothing; and that for EPT lasR reads no such flag. Answers OQ-82 with option (a) | User, 2026-12-22 |
| D123 | Names of metrics | A metric name is split at its last underscore, and text after the number of a function is refused (FX-10, V150). The owner was told the cost: `z_p99_max` is read as the maximum of an attribute `z_p99`. Answers OQ-23 with option (b) | User, 2026-12-22 |
| D124 | Filter texts of which lasR reads a part | An error that says to give several conditions (FX-1, FX-5, V151), also when the text before the operator, the attribute, holds a character of an operator, which the reviewer of P2a-2 added. The examples given to the owner were `Z > 5 & Z < 10` and `5 < Z <= 10`. Answers OQ-80 with option (a) | User, 2026-12-22 |
| D125 | Generated names of several files | Attributes that have generated names (D34, D120) are matched between files by the name each has in its own file, so that their values are never mixed (DM-9). Answers OQ-83 with option (b) | User, 2026-12-22 |
| D126 | The bounds of `-keep_scan_angle` | Compared as lasR does, in 32 bits, which can miss points exactly on a bound (FX-7, `flag_keep_scan_angle_bound`). Answers OQ-84 with option (a) | User, 2026-12-22 |
| D127 | Two extra-bytes attributes of one alias | Both keep their values under generated names, where D34 makes the second of a name opaque: two named `z`, or two named as aliases of one built-in attribute, such as `i` and `intensity` (DM-3). The example put to the owner was "such as `z` and `Z`", which was wrong: `Z` is a canonical name, and stays under D34. Goes beyond D120 | User, 2026-12-22 |
| D130 | A panic in the I/O scheduler's own bookkeeping | It cancels the run, with the cause: every read that waits or comes later ends with an internal error that carries the panic's message, and nothing hangs (EN-43, 5.2). The owner was told that a request that panics is already handled; that if the bookkeeping itself panicked, the worker would die while still counted as idle, a read of metadata would hang for ever, and another read would be told wrongly that the run was cancelled; that no such panic is known today, but the rule for the limit of requests is about to be replaced (P1-5c) and that code runs there; and that the specification did not say what should happen. The other options were to catch the panic and go on with bookkeeping that may be half updated, and to leave it | User, 2026-12-22 |
| D131 | The margin around the cubes of EPT nodes | A full step (IO-40), which amends D92: half a step of the scale of the dataset for the rounding of its writer, and half a step of the scale the points are read into for that of the reader. The owner was told that without the second half up to 284 of 3,000 test queries lost points in silence when a dataset is read into the scale of another source; that in its own scale it matters only when the offsets of the tiles do not fit together, which was not seen in a real dataset; and that the cost is higher than said for D92, 0.7 to 8.7 % more tiles for queries built to hit the edges of tiles, and about 0.03 % for ordinary ones | User, 2026-12-22 |
| D132 | Points of an EPT tile outside its cube | The rule of D86: a query of a region that left nodes out is an error, a read that left nothing out gives a warning (IO-40). The owner was told that with two tiles swapped, or wrong bounds, a query of a region misses points in silence (0 of 10 found in the tests of the review), as in lasR and PDAL; that the check costs no request and almost no time; and that it sees only the tiles that were read | User, 2026-12-22 |
| D133 | How much of an EPT hierarchy is checked | All of it when the dataset is local, before the first query; of a remote one the pages that a query needs, its total being compared when all were read anyway (IO-39). The owner was told that comparing the total with the count of `ept.json` shows a tile that the hierarchy leaves out, but only once every page was read; that each page of a remote dataset is a request, 282 (1.2 MB) for a dataset of 2 billion points where a small query needs 9; that one unreadable page would then fail a query elsewhere; that lasR and PDAL never notice; and that a small query of a remote dataset can still miss such a tile in silence | User, 2026-12-22 |
| D134 | Limits on the records of a file | The header with its variable-length records, the first 4 MiB of the file, beyond which the file is refused; the CRS and extra-bytes descriptors in extended records, 1 MiB together, beyond which they are skipped with a warning and the points are still read; at most 1,000 extended records, the rest not listed, with a warning (IO-33). The owner was told that a hostile file or server can use the sizes a header announces to fill memory, that up to 64 headers are read at once, that the reviewer measured about three times these sizes in memory for each file, and that 64 hostile headers should stay near 1 GB with these numbers and take about 6 GB with the wider ones first built, 16 MiB, 16 MiB and 10,000. Measured since, as built: 11 MB for one hostile header of 77,600 records and 460 MB for 64 read at once, 690 MB if all 64 were at their greatest at the same moment. The numbers given here before, 306 and 700 MB, were too low: a review measured 25 MB for one and 881 MB for 64, until the records were no longer copied. Nor were those the worst: a header of 21,483 extra-bytes descriptors took 32 MB, 64 of them 1.2 to 1.4 GB (P1-9d), until D166 limited those in variable-length records too. These figures count what is allocated; as the program runs, more memory is resident, which the owner has accepted (D175). IO-33 has both, those of a catalog that keeps the list of the records too. Answers OQ-92; its limit of a chunk table, 10,000,000 chunks, was not put to the owner and stands as built | User, 2026-12-22 |
| D135 | The metadata kept for a run | At most 256 MiB, a setting (IO-11). Beyond it what was used longest ago is dropped, and fetched again if it is needed, so that a run never fails for it; a reader gives its raw bytes back once it has parsed them, as the catalog does (`forget_metadata`); an object of more than a quarter of the limit is used and not kept. Built with P2a-4, which owns what a run keeps in memory. The owner was told that nothing limits it today, that a server with many large index pages could fill the memory, and that the limit covers only what is kept: bytes arriving at the same moment can still reach about 2 GiB with a hostile server. The other options were no limit for now, and an error when the limit is passed. Answers OQ-93 with option (a) and two refinements of the reviewer | User, 2026-12-22 |
| D136 | The coordinates that decide which chunk owns a point | Those the source gives, before they are converted to the scale of the chunk (DM-14, DM-16, DM-20 to DM-23), and the same for the cell of a raster (DM-29). Two chunks may have different first sources and so different scales; tested once converted, a point near their edge could have two owners or none | User, 2026-12-22, when the owner asked for an outside critique of the specification to be checked and applied, with what was found |
| D137 | GPS times of two encodings in one written file | A file that keeps `gpstime` holds times of one encoding, GPS week time or adjusted standard GPS time: when its sources have both, it is refused before a point is read, with an error that names two of the files, one of each (IO-27). The critique of an outside reviewer had shown the mix. The owner was told that LAS files store GPS time as seconds within a week or as seconds since a fixed date, marked by one bit for the whole file; that lasR writes the mix without a word (V97), so that this is stricter; that the way out is one output file per source, or removing the GPS time attribute first; and that a folder with a single odd tile cannot be merged until the user decides what to do with it. The other options were a warning with the file written as in lasR, and a warning with the GPS time dropped | User, 2026-12-22 |
| D138 | The buffer of a raster with a window | `h + res` (FX-15): `h`, half of what the window exceeds the cell by, counted from the cells a chunk writes and not from its core region. For a window not larger than a cell it is `res`, as before. D142 adds `h` to it for merged rasters | User, 2026-12-22, when the owner asked for an outside critique of the specification to be checked and applied, with what was found |
| D139 | Sources whose GPS times are all 0 | They count as their header says, so that such a file beside sources of the other encoding is refused as any other is (D137, IO-27). The owner was told that many files have a field for the time that holds only zeros, that such a file is refused beside tiles of the other kind because only reading all its points would show it, and that the user removes the attribute or writes one file per source. The other options were to refuse only when a real time turns up, possibly after hours, and to read those files once in advance. Answers OQ-96 with option (a) | User, 2026-12-23 |
| D140 | Sources whose header gives the wrong GPS time encoding | The header decides, and `write_las` gets an option, built in P2a-7, that states which encoding the times are of, for users who know that their headers are wrong (IO-27). The owner was told that `pdal translate` marks files as week time by default although the times are the other kind, that the error says how many files are of each kind, and that LAStools can correct a header. The other options were no option, and a warning in place of the refusal. Answers OQ-97 with options (a) and (b) | User, 2026-12-23 |
| D141 | Written attributes that PDAL takes for its own | When a file is written with an extra-bytes attribute that PDAL takes for one of its own dimensions, such as `z` or `class`, one warning per run names the attribute and says that PDAL will show its values as heights or classes (IO-23). The attribute keeps its name (D120, D127). The owner was told that lasR and lasr-rs read such files rightly, that the source has the same problem, and that the summary of `pdal info` still shows the right range. The other options were to say nothing, and to write the attribute under another name. Built with the stage `write_las` in P2a-7 | User, 2026-12-23 |
| D142 | The cells that only a window reaches | With a window larger than the cell, a chunk also writes the cells within `h` of its core box, with a buffer of `2h + res` (DM-30, FX-15), so that the raster does not depend on how the run is cut. The owner was told that such cells hold no point and only the window reaches them; that lasR leaves them empty in a chunked run, about 435 of 52,112 cells on the `bcts` tiles at 2 m with a window of 6 m; that in the author's model of 700 layouts the raster was then always that of a run in one piece, which the reviewer was checking, having preferred lasR's way before the model existed; that nothing changes when the window equals the cell; that it costs 3.6 % extra points in place of 2.4 %, and up to 15.0 % in place of 8.9 % for a window of 25 m on cells of 5 m; and that it is one more difference from lasR (V162). Queries keep to the cells of their own region. Answers OQ-95 with option (b) | User, 2026-12-22 |
| D143 | The cells at the rim of a circle query | As lasR: the disc grown by the need is read, and a cell at the rim can miss points (FX-15, DM-32). The owner was told that whole cells would read 5 to 24 % more area. Answers OQ-94 with option (a) | User, 2026-12-22 |
| D144 | Points outside the declared box of their file, in rasters of metrics that do not stream | They may be missing from the raster, and the report counts them (DM-24). The other options were an error, and reading every file once beforehand to correct its box. Answers OQ-98 with option (a) | User, 2026-12-22 |
| D145 | S3 access that stops working during a run with `--allow-missing` | The run ends with the cause, for every remote format: "missing" covers only data that is really absent or refused (IO-17, IO-20). The owner was told that, as built, a part of the index of a COPC file that could not be read because temporary credentials had expired and could not be renewed would be listed as missing, and the run would go on without it. The other option was to list those parts as missing, with the cause. Follows D50 | User, 2026-12-23 |
| D146 | EPT tiles of a coarser scale than the probe tile | An exception to D132: they give a warning, not an error, which says that a query of a region may miss points at its edge (IO-40). The owner was told that points within half a coarse step of the edge of a region can be missed; that in one made-up dataset 14 to 42 of 3,000 queries were short; that an error would refuse thousands of queries that are complete, and in two of the reviewer's three lossy datasets would catch none of the incomplete ones; and that no real dataset like this is known. The other option was an error. The warning is not certain to come: it appears only when a tile that is read shows it, and in two of the reviewer's sets 3 and 4 of 3,000 queries were short without it (found after the answer) | User, 2026-12-23 |
| D147 | The largest EPT hierarchy that is read, and the list of its missing pages | 8.4 million nodes over all pages, as D87 for COPC: a larger hierarchy is refused with an error that says so. When units may be missing and more than 1,000 pages are, the report names the first 1,000 and counts the rest. The owner was told that a page is limited to 32 MiB but nothing limits all of them together; that a hostile hierarchy can name millions of pages that do not exist, 2 million taking 6.4 s and 2.3 GB for the list alone in the reviewer's test; that the numbers were proposed and not measured; and that a real dataset of 2 billion points has 282 pages and 1.2 MB of hierarchy. Built in P1-8b, for COPC's missing pages too, whose number D87 bounds only at 4.2 million | User, 2026-12-23 |
| D148 | When a raise of the limit of requests in flight asks for a new proof | Each raise needs a proof, as D81 says; a raise that lets no request start, because as many are in flight as the new limit after a fall, asks for no new one, so that the limit may rise step by step while requests under way are finishing (IO-6). The rule as first built asked for a new proof after each raise, which no request in flight could give. What the choice rests on, as the owner was told: after a stop of some seconds the rule as built is slow to speed up, 303 s against 125 s with the change for 400 pieces of 2 MB from a slow server that is silent for 6 s in every 20 s; one simulated case with short stops is slower with it, 217 s against 165 s; in 5,000 simulated workloads it lost no more reads than the version as built; the third option, to raise without a proof as the rule as compared did, lost reads in 5 against 2. Answers OQ-100, on the reviewer's recommendation | User, 2026-12-23 |
| D149 | A failure of the network during a run with `--allow-missing` | A failure of the network or an overloaded server that lasts after all retries (IO-9) ends the run with its cause, for every remote source: "missing" is only data that is absent or that may not be read (IO-17). The owner was told that such a piece was listed as missing and the run went on without it, although the data probably exists, so that results could lack it; and that a run over one bad server now stops. The other option was to keep listing it. Built in P1-6d. Answers OQ-103 with option (b) | User, 2026-12-23 |
| D150 | `lasr info` over several sources when S3 refuses one of them | The others are reported and the refused one is named, with the exit status of D104, as for a file that cannot be read. The owner was told that the alternative is to stop at the first error of access. Built with the second half of P1-11. Answers OQ-104 with option (a) | User, 2026-12-23 |
| D151 | An `ept.json` that counts 0 points while its tiles hold some | It is opened, with a warning, and its count is not known (IO-44). Answers OQ-99 with option (a) | User, 2026-12-23 |
| D152 | An `ept.json` listed by a VPC | Refused in version 1 (IO-46). The owner was told that lasR fails on it too and that PDAL reads it. Answers OQ-101 with option (a) | User, 2026-12-23 |
| D153 | `#` and `?` in the names of a VPC on S3 | A `#` is part of the name; a `?` is refused with a message that names the character, because it may be a pasted signature, of which nothing is shown (IO-46). Answers OQ-102 with option (b), for relative names. The same rule holds for full `s3://` and `/vsis3/` locations in any VPC, which the owner confirmed: a VPC lists names of objects, whatever their form | User, 2026-12-23 |
| D154 | A signed HTTPS link whose signature expires during a run | The run ends, also with `--allow-missing`: on 400 and 401 always, on 403 only when the URL has a query string, where the signature is (IO-17). A 403 for a link without one still leaves the unit out. The owner was told that until then all three left pages and tiles missing, so that large parts of the data could be left out when a link expires, and that signed links often last about an hour. Follows D145 and D149. Answers OQ-105 | User, 2026-12-23 |
| D155 | Several GeoTIFF key directories in one file | The first is the CRS, as PDAL reads it, and a warning says when a later one says something else (DM-35, IO-24). The owner was told that lasR takes the last and warns (V165), and that lasr-rs took the first without a word, so that it could report another CRS than lasR and not say so. Answers OQ-106 with option (a) | User, 2026-12-23 |
| D156 | A `#` in an S3 location typed as an input | Refused, as before (IO-2): it may start a fragment pasted by mistake. The owner was told that a name which `lasr info` prints for a file of a VPC, such as `s3://bucket/a#1.las`, can then not be typed back as an input | User, 2026-12-23 |
| D157 | How many pages the search for the probe tile of an EPT dataset reads | Give up early: opening fails with a clear error once 1,000 pages were read, or 16 pages had to be left out, before a tile was found (IO-38). The owner was told that a normal dataset has a usable tile on the first page, and that without a limit a broken or hostile remote dataset could keep the opening busy for about 5 days (calculated at 50 ms a request, not run). The other options were no limit but that of D147, and to read the pages of one depth together. Answers OQ-110 with option (b) | User, 2026-12-23 |
| D158 | A 403 after a redirect, when only one end has a query string | A query string at either end counts: in the link given or in any URL that a redirect led to, it makes a 403 end the run, also with `--allow-missing` (D154, IO-17). The owner was told that no data is then left out silently, but that a run on an archive that redirects plain links to signed ones stops at the first file it may not read. Answers OQ-115 with option (a) | User, 2026-12-23 |
| D159 | An EPT hierarchy found to be too large in the middle of a run | The run ends, also with `--keep-going`: the dataset is refused for good, and `Error::concerns_run` is true for that error (IO-39, EN-44). The owner was told that such a dataset cannot be read completely whatever happens next, and that otherwise the parts finished before stay in the output, how many of them can differ from run to run. The other option was to fail that part alone. Answers OQ-111 with option (a) | User, 2026-12-23 |
| D160 | The list of the missing tiles of an EPT dataset | As that of its pages (D147): the first 1,000 by key are named, and the others counted, with the sum of the points that the hierarchy gives for them (IO-17). The owner was told that a hostile file that names 1 million absent tiles used about 1.2 GB of memory. The other option was to name every tile. Answers OQ-112 with option (a) | User, 2026-12-23 |
| D161 | Points of a COPC node outside its cube, and the run | They end the run, as those of an EPT tile do (D132), also with `--keep-going`, when a query left nodes out (D86): an error of its own kind, for which `Error::concerns_run` is true, apart from the damage for which a local file is read as plain LAZ (D84). The owner was told that chunks done before may lack points; that as built only the part that finds it fails, so that short parts would stay in the output; and that it is built as a separate small change before `--keep-going` exists: P1-7d. The other option was to leave it as built. Answers OQ-113 with option (a) | User, 2026-12-23 |
| D162 | A local file that cannot be read for a reason that may pass | The run ends, also with `--allow-missing`: only files that do not exist, may not be opened, or are not regular files are left out, and any other read error ends the run (IO-17). The owner was told that with no file descriptor left a local EPT dataset gave 31 points and listed 6 tiles as missing, without an error. Extends D149 to local files. Answers OQ-116 | User, 2026-12-23 |
| D163 | A remote tile that is no LAS or LAZ file at all | The run ends, also with `--allow-missing`: such a tile is, for example, a sign-in page that a server sends with 200 once a session has expired. A tile that begins as LAS (`LASF`) and is damaged is still left out (IO-17). The owner was told that until then it counted as damaged and was left out. Built in P1-8c. Answers OQ-117 | User, 2026-12-23 |
| D164 | A file that the command line of `lasr info` names itself and that is missing or cannot be read | It is treated like one of a directory or of a VPC (D104): the others are printed, this one is named, and the exit status is 1 (CL-4). The owner was told that `tiles/*.las` then behaves like the directory `tiles/`, and that a typing mistake no longer stops the command. Answers OQ-90 with option (a) | User, 2026-12-23 |
| D165 | A remote EPT hierarchy page that is no index page at all | The run ends, also with `--allow-missing`, by the same rule as for tiles (D163): an answer that does not even start like an index page (JSON) ends the run, and a damaged index page is still left out (IO-17, IO-39). The owner was told that a sign-in page may come in place of an index page too, and that every tile listed below that page was then left out. Built in P1-8c. Answers OQ-118 with option (b) | User, 2026-12-23 |
| D166 | Many extra-bytes descriptors in variable-length records | At most 1 MiB of descriptors is read of a file, the first 5,461, as of extended records (D134), with a warning beyond that; the bytes that the others describe are carried unread, and a copy keeps them and every descriptor (DM-3, IO-23, IO-33). The owner was told that a header that lists about 21,000 took 32 MB and 64 of them up to 1.4 GB, where about 1 GB had been accepted, and that with the limit one takes 15 MB and 64 about 590 MB. Measured since, as built: 17 MB for the worst header found, and as the program runs more than was told for 64 (D175, IO-33). Answers OQ-125 | User, 2026-12-23 |
| D167 | A directory that the command line of `lasr info` names and that is not there or cannot be listed | It is treated as a file is (D164): the rest is printed, the directory is named as unreadable, and the exit status is 1 (CL-4), so that no typing mistake stops the command. Answers OQ-127 with option (b) | User, 2026-12-23 |
| D168 | `lasr info` over many files of a server that does not answer | Once 3 files in a row got no answer after all their retries, and none from that server was read, its other files are named as unreadable without being asked for (IO-45, CL-4). The owner was told 3 minutes for 1 file, 28 for 16, and by calculation about two days for a thousand. A run ends with the first such failure as before (D149). Answers OQ-128 with option (b). D186 and D187 count every failure that says nothing of the file | User, 2026-12-23 |
| D169 | A request of metadata in flight that nobody waits for any more | It ends by itself, as built (IO-11): healthy servers keep their connections. Whether its connection should be closed after some seconds is looked at again if real servers show that the wait matters. The owner was told that a server which never answers can hold a connection slot for 30 to 80 s. Answers OQ-120 with option (a) | User, 2026-12-23 |
| D170 | `lasr info` over many files that a server redirects to one that does not answer | Such a file counts among the 3 in a row of D168, for the server that is named: "Yes, count them. After 3 files in a row whose redirect leads to a silent server, the archive's other files are named as unreadable without being tried, even if some might have been redirected elsewhere." (IO-45). Answers OQ-129 with option (b) | User, 2026-12-23 |
| D171 | A remote EPT hierarchy page that is a message in JSON | The run ends, also with `--allow-missing`, when the answer is complete JSON and none of its entries looks like an entry of an index page; index pages that are cut or partly damaged are still left out (IO-17, IO-39). The owner was told that `{"error": "session expired"}` begins like an index page, and by D165 was left out as a damaged one, with everything listed below it. Built in P1-8c. Answers OQ-135 with option (b) | User, 2026-12-23 |
| D172 | A remote LAS or LAZ file that is none at all, in the middle of a run | The run ends, also with `--keep-going`, as for EPT tiles (D163) and as when the server refuses access (401): a sign-in page may arrive in place of a file, and every later file may fail the same way (IO-17, EN-44). For `lasr info` it is one unreadable file (D104). Built in P1-8c, before `--keep-going` exists. Answers OQ-136 with option (b) | User, 2026-12-23 |
| D173 | A header that makes a reader of lasr-rs panic, in `lasr info` | "Name it, print the rest. The file is listed as unreadable with 'internal error', the others are printed, and the exit status is 1." (EN-43, CL-4). A run ends with it as before (D149), and a panic of the scheduler ends the command (D130) | User, 2026-12-23 |
| D174 | Files with extra-bytes descriptors that were not read (D166), merged into one | Keep the values, drop the names: the values of the unread fields stay in the merged file, but without names, and a warning says so (DM-9, IO-23). No value ever gets a wrong name. The owner was told that lasr-rs cannot tell whether the unread fields of such files match, and that as first built values of one file could end up under the field names of another | User, 2026-12-23 |
| D175 | The memory that hostile headers take as the program runs | The real figures are accepted: nothing changes in the program, and the specification gives what was measured and how (IO-33). The owner was told up to about 1.2 GB for 64 hostile files opened at once, up to 1.9 GB for `lasr info`, and up to 2.4 GB before D166, where about 590 MB had been told and about 1 GB accepted (D134), and that normal files do not come near this; told since that `lasr info` was measured at up to 2.0 GB, they kept the decision | User, 2026-12-23 |
| D176 | An empty answer in place of an EPT tile or index page | It is retried first, like a server error (503), and ends the run only when it stays empty (IO-9, IO-17). The owner was told that a server may answer with success and send nothing, for example when a gateway is briefly in trouble, that this ended the run at the first empty answer, and that a file that really is empty costs a few extra requests. Built in P1-8c. Answers OQ-137 with option (b) | User, 2026-12-23 |
| D177 | A cancel on Windows while a server hangs (OQ-121) | "Leave it for now." It stays as built and described in 5.2, and is looked at again before a program embeds lasr-rs on Windows. The owner was told that each request to a server that hangs can keep a thread and a connection for up to 30 s, for at most 64 requests, that reads have their error at once and that lasr-rs exits without waiting. Answers OQ-121 with option (a) | User, 2026-12-23 |
| D178 | A LAZ file that is cut short, for example by a broken download | "Warn." `lasr info` and the start of a run warn that the file seems to be cut short, where what opening it brought shows it, without another request (IO-24). The owner was told that until then `lasr info` says nothing of it, that the error comes only when its points are read, so that nothing is lost silently, and that in most cases the damage can be noticed right away. After the review the main session settled two points in the terms of this decision: a file cut in its extended records is warned of too, compressed or not, and so is a COPC file, whose reader refuses it later | User, 2026-12-23 |
| D179 | Files merged into one, of which a later one holds what does not fit the fields of the first | Stop with an error. The merge ends before writing and names the file and the field: nothing is lost silently, but the user has to change the order of the files or leave one out (DM-9). D184 says which typed fields stored with another data type do fit. The owner was told that the first file decides which fields the merged file has, that points can also carry extra bytes that have no name, and that not everything fits when a later file has more of these per point than the first, or stores a field of the same name with another data type; and that this is not built yet | User, 2026-12-23 |
| D180 | A virtual point cloud on a server that `lasr info` may give up | It is no file that its server gave (D168): only the files that it lists are, so that an archive that gives the VPC and then no file is given up after 3 in a row, also when it redirects them to a server that does not answer (D170, IO-45). The owner was told and may change it. The review had 400 files of such a VPC all asked for | Main session, 2026-12-23, on the owner's delegation of that day |
| D181 | What a server is on S3, for D168 | Each bucket counts apart, not the endpoint for all of them (IO-45): a bucket that does not answer keeps no file of another from being read. When the endpoint is down, each bucket costs 3 files with their retries. The owner was told and may change it. The review had 5 files of a sound bucket left unasked after 5 of a silent one | Main session, 2026-12-23, on the owner's delegation of that day |
| D182 | The numbers of threads that decide QR-1 and QR-2 on a machine with more than 16 logical CPUs | 1, 4, 8 and 16, those of the baselines. Others, such as one for each core and one for each logical CPU (18 and 36 on the machine of P1-11), are measured and reported beside them and not judged, and so is lasR with one CPU more than it has workers. `tools/bench/readers.py` gives its verdict so | Main session, 2026-12-23, on the owner's delegation of that day |
| D183 | Settings for the first read of a remote file and for remote `.lax` files | Neither exists. The first 64 KiB, which are read of a remote LAS, LAZ or COPC file when it is opened, are a fixed number (IO-33), and a remote source is not looked at for a `.lax` file (IO-48). Either becomes a setting when somebody needs it. Before, both requirements spoke of a setting, and none was built | Main session, 2026-12-23, on the owner's delegation of that day |
| D184 | Typed extra attributes that a later one of several merged files stores with another type, scale or offset | Converted only where the headers show that no value can change, as `u8` into `u16` with the same scale and offset; otherwise the merge stops before writing and names the file and the field. DM-9 has the exact test. Built-in fields, such as the scan angle, are converted as before. This applies D179: there the owner chose to stop where not everything fits, and a conversion without loss is a case in which everything does. Before, DM-9 converted every typed field with rounding, `f32` 12.7 into `u16` as 13 without a word, and a value that did not fit could end the run after writing had begun | Main session, 2026-12-23, on the owner's delegation of that day |
| D185 | Opaque extra attributes that two merged files describe with one type and another scale or offset, or that only one of them describes | The merge stops before writing and names the file and the attribute (DM-9), as D179 has it for what does not fit. The bytes would fit, but a reader of the merged file would scale those of the later file by the descriptor of the first, and so read other values. The other option was to keep the bytes, with a warning. Built with the rest of DM-9, in P2a-4. Answers OQ-126 with option (a) | Main session, 2026-12-23, on the owner's delegation of that day |
| D186 | `lasr info` over many files of a server that is overloaded or failing | A file whose request still fails after all the retries of IO-9 with 408, 429, 500, 502, 503 or 504 counts among the 3 in a row of D168, as one that gets no answer does. An answer that says something of the file, such as 404, 403 or 410, or a file that is damaged or none, still ends the row, and a server that has given a file is never given up. The message of the files that are not asked for says what happened (IO-45, CL-4). As built before, 1,000 files took about 35 minutes. Answers OQ-130 with option (b). D187 widens it | Main session, 2026-12-23, on the owner's delegation of that day |
| D187 | `lasr info` over many files of a server that does not finish its answers, and any other failure that lasts | Every request for a file that still fails after all its retries counts among the 3 in a row of D168, whatever the reason, since it says nothing of the file: no answer, the statuses of D186, a lost connection, a body that stops or is cut. What is not retried still ends the row: 404, 403 and 410, a file that is damaged or none, a length that changed. The message says what happened, and does not call a server overloaded that stops in the middle of its answers (IO-45, CL-4). As built before, 1,000 files would have taken about 37 hours (calculated). Answers OQ-131 with option (b) | Main session, 2026-12-23, on the owner's delegation of that day |
| D188 | The names in a VPC on this machine or on S3 | They are plain paths and the locations of IO-2, as built (IO-46): a name with `%20` for a space is a file that is not found, an error that names the file, and a `file://` URL is refused, an error that names the VPC, the number of the feature and the scheme, and on purpose not the `href` (IO-4), so that nothing is lost silently. It is looked at again when such a VPC is met. Answers OQ-54 with option (a) for a VPC that is not read over HTTP, for which D107 does | Main session, 2026-12-23, on the owner's delegation of that day |
| D189 | The end of phase 1 without the owner's read of a private S3 bucket | Phase 1 ends, and the owner makes the read later (P1-6). Until then the read of the S3 server of the nightly workflow, a fork of MinIO (D97), stands in, as the plan allows, and the plan names the gap: S3 itself has not been read with real credentials, as far as is recorded (section 5, Exit). Nothing in phase 2a waits for it | User, 2026-12-24 |
| D190 | The box of a source whose VPC declares another than the header of its file | The VPC's stands, with the warning that IO-47 gives once the file is opened: it decides the chunks, the box of the catalog, the area and which sources a query or a buffer reads, as in lasR (V107), and the chunks of a run do not depend on whether the files were opened before planning. DM-24 keeps the points outside it, of the files and units that are read. A query that meets the box of the file and not that of the VPC never opens the file, as in lasR: it gives neither its points nor the warning. Looked at again when a VPC whose boxes are in degrees is met, where the rounding of lasR's writer matters. Answers OQ-53 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D191 | An index found wrong while points are read | The run ends with an error that names the file, its index and the record, and says to delete the index or to write it again, also with the option to keep going (EN-44): chunks that finished through the index may have lost points, as with a misplaced node (D132, D161). OQ-44 recommended to drop the index and to read those chunks again where their results are not out yet. Per-chunk files go out as their chunks complete, so that the same run would then fail or not by the number of threads (EN-40), and for the other pipelines it would need a run that takes chunks back, for a case that deleting one file repairs. Answers OQ-44 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D192 | Which chunks count in the `area` of `summarise` | As lasR: every chunk that was set up, those without a core point included, but not those stopped by `stop_if` nor the sources flagged `noprocess`. The area is that of the regions processed, and the rows of the metrics are those of the same chunks (D25, ST-3). So a chunk that fails while the run keeps going counts too, since it has its row (EN-44). Answers OQ-15 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D193 | A source that gives a chunk only buffer points | It is held to the rules of DM-9 only for the attributes that something looks at in buffer points, the filter of the reader included, and for every one with `keep_buffer`; it does not decide the schema of the chunk, so that a neighbour takes no attribute from it. A point of the chunk's own that it gives after all and that does not fit fails that chunk, and with it the run, unless it keeps going (EN-43, EN-44). lasR takes the first file that meets the box with its buffer. Answers OQ-146 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D194 | An attribute that differs between sources and is not read | Not checked, since no result depends on it. A run that writes points reads, and so checks, every attribute that is alive where it writes; one that a stage removes before any use is not read (EN-11), so that removing it is a way out where it does not fit. Answers OQ-147 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D195 | The schema of the chunks of a run that writes a merged file | That of chunk 0, scale and offset included: every chunk is read in it, so that an attribute which chunk 0 has is not lost through a chunk whose first source lacks it, two types that do not fit stop the run (D179), and a value is rounded once. The other stages of the run then see the numbers of chunk 0. Answers OQ-148 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D196 | Undocumented extra bytes of type 0 without a name in one source, bytes without a descriptor in another | An error, as for every descriptor that only one of two sources has (D185). Answers OQ-149 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D197 | Names of extra bytes that are not UTF-8 | Compared as the reader gives them, with the bytes replaced that are not, so that two names that differ in them alone are one. Refusing them would stop runs over tiles that all have one Latin-1 name. Answers OQ-150 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D198 | The most chunks of a run | 1,000,000 by grid, or pieces of an automatic split: more is an error before anything is read, since such a number comes from a `chunk` in the wrong unit. Chunks by file and by query have no limit, being as many as the user gave. At 100 m the limit still covers 10,000 km². lasR has none and fills the memory. Answers OQ-141 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D199 | The index of a chunk when sources or queries make none | It keeps the number of its source or query, with gaps, as in lasR, so that `chunk_id_below` stops the same chunks (EN-47). Answers OQ-142 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D200 | A large rectangle query over several sources, one of them an octree | Split only when the declared box of one source alone touches the rectangle; else it is processed whole, within the budget (EN-25). Cutting along the octree of one source would decode nodes of the others several times. Looked at again if such queries turn out to be common. Answers OQ-143 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D201 | What identifies a piece of a chunk that was split | The pieces share the index of their chunk, outputs are ordered by the place in the order of all chunks and pieces, and the seed of `sampling_*` comes from the index and the number of the piece (EN-30, EN-41). So a split of one chunk changes neither the index nor the random numbers of a later one. Answers OQ-144 with option (c) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D202 | Points of a file with a stale header inside a query whose chunk does not read the file | They count among those without an owner in the run report, when their unit is read at all, as for chunks by grid (DM-24): the user asked for the region and does not get the point. Answers OQ-145 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D203 | A query that meets a source only through its buffer, outside the box of the catalog | Its core region is empty. Its coordinates in output names (EN-34) and the box that `outside_bbox` tests (EN-47) are those of the query, not clipped to the catalog, and it writes no raster file (EN-46). lasR takes a clipped box whose minimum is above its maximum, and ends the run with an error of GDAL at a raster. | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D204 | An output of `write_las` that ends neither with `.las` nor with `.laz` | An error with the pipeline, before anything is read. LASlib writes text, other formats, or a LAS file under another name than the result gives (V226). `a.copc.las` is written as `a.las`, as lasR does. Answers OQ-166 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D205 | Whether an output is sent to the disk before it takes its name | Always, so that a power cut leaves no empty or cut file under a final name. It cost 11 to 44 ms more for each file of 100 kB, and nothing beyond the noise for files of 20 MB and more, when it was measured on 2026-12-24. Answers OQ-167 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D206 | A `.lax` index beside a file that an output replaces | It stays, with a warning that names it: it describes the points of the old file, but `a.las` and `a.laz` share `a.lax`, and a run deletes no file that it did not make. A later run of lasr-rs drops such an index with a warning or ends with an error (IO-48, D191); lasR uses it (V86). Answers OQ-168 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D207 | When `progress_file` reaches 100 | When the run has gone through its chunks and its files are committed, also with chunks that failed under `--keep-going`, which count as done, so that who waits for it does not wait for ever. A run that an error or an interrupt ends never reaches it (EN-48). | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D208 | What else keeps a chunk from being cut by the automatic split | `head n`, which keeps the first n points of each chunk, and a `write_las` with `keep_buffer` to one file for the run, which would write the points along the inner cuts more than once. Not `info`: it describes the source and needs no point, so its text is printed once for the pieces of a chunk. Answers OQ-171 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D209 | A WKT that cannot be read in `set_crs`, and a code outside the EPSG table beside one that can | The first is an error at plan time, as in lasR, since a text typed into a pipeline can be corrected. The second is accepted and is the code reported, with a warning when the root of the WKT carries another: the WKT is the CRS, and the table lacks many valid codes. Answers OQ-172 with option (a for the WKT, b for the code) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D210 | A stage that names an attribute the points lack, when the source has descriptors that were not read | An error, for `add_attribute`, `remove_attribute(s)` and `keep_attributes` as for conditions and metrics: the attribute would be there twice, stay, or be lost without a word. Only a file that is damaged or made to do harm has more descriptors than are read (D166). Answers OQ-173 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D211 | The name of a short form in `add_attribute`, such as `t` or `N` | An error, whatever the points have (V231): a short form always means its attribute (DM-5). lasR adds one of that name where the points lack the attribute, which filters and metrics then do not see. | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D212 | What a merged output holds of a chunk that failed with `--keep-going` | Nothing: the output is told that the chunk ended incomplete and takes back what it wrote of it, a LAS or LAZ file by being cut where the chunk began. Leaving the points would put a part of a chunk into the file without a word in it. Answers OQ-151 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D213 | A panic in the work of a chunk with `--keep-going` | The chunk has failed, as after any error of it, and the others run; the message says that it is a defect to be reported, and the exit status is 1. The stages are shared and never changed, so that nothing of the panic is left. A panic of an output, or while a header is read (EN-44), ends the run. Answers OQ-152 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D214 | The numbers of the runner that nobody had set | At most two chunks at once for each thread of the pool; 64 MiB in memory and 16 GiB in the spill file for the pieces that wait at an ordered output; a budget of 1 GiB when the system does not tell its memory. None is measured: P2a-4f checks them on the benchmark tiles and on the replay of the remote query, and may change them. Answers OQ-153 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D215 | The limit of a control group that others share | At each level the limit, `memory.high` included, less what the group holds beyond its file cache, inactive and active, which the kernel takes back when memory is short: so that 'available' means the same as for the system (EN-22). Answers OQ-154 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D216 | Signals beside the interrupt | `SIGTERM` and `SIGHUP` cancel the run as the interrupt does (EN-45), with the exit statuses 143 and 129, so that a batch system or `docker stop` leaves no temporary file. Only a `SIGINT` that comes half a second or more after the first signal of any of the three ends the program at once: one signal often comes twice, as when a terminal is closed or from `timeout`. One that was ignored when the program started stays ignored. Answers OQ-155 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D217 | A chunk of a LAZ file, or the list of its chunks, that takes more than the whole memory budget | An error that ends the run and names the length and the limit, also with `--keep-going`, so that what a run gives does not depend on the memory of the machine. A unit up to the whole budget is read, alone and with the warning of EN-25. Answers OQ-161 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D218 | How much of a remote header the catalog keeps for the reader of the points | Up to 16 KiB a file: ordinary headers take 1 to 6 KB and cost no second request, and 10,000 files hold 164 MB at the very most (IO-33). A longer one is asked for again. Answers OQ-162 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D219 | A remote file replaced by another of the same length after the catalog read its header | The catalog keeps `ETag` and `Last-Modified` too. Where one differs at the first answer for the points, the header is read again: the same one goes on, since servers behind a balancer give different tags for one file, and another is the error that the file changed (IO-1). Answers OQ-163 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D220 | The longest unit that is asked for whole when no engine gives a memory budget | 4 GiB (`max_unit_bytes`, EN-42): neither a LAZ chunk nor a node of COPC can be longer, so that `lasr-io` used as a library refuses no sound file, and what arrives is still only what a server or a file really has. Answers OQ-156 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D221 | A node of a COPC file that is longer than the memory budget of the run | It ends the run, whatever `--allow-missing` and `--keep-going` say, as a LAZ chunk does (D217): the file may be sound, and a unit left out would make the result depend on the memory of the machine. Answers OQ-157 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D222 | What the I/O layer takes of a small memory budget | Half of it at most: a quarter for the bytes not decoded yet and an eighth for each of its two caches (`SchedulerSettings::with_budget`, EN-23). It costs a few requests more, 220 for 200 tiles at worst in what was measured, and never fails. Answers OQ-158 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D223 | Memory that the allocator of the system keeps after it was freed | Nothing yet. P2a-4f measures a whole run and holds it to its budget by what the system reports for the process (EN-22, EN-28), not by what lasr-rs counts. If that fails, glibc is told when to give blocks back, or to use two arenas. Answers OQ-159 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D224 | For how many chunks the units are listed at a time | For a window of chunks that follow each other: up to 4,096 chunks, 128 open sources and 1,048,576 uses of a unit (EN-13). A unit that chunks of two windows need can be read twice. A limit on the whole run would refuse sound runs, and the whole list of a run of a million chunks takes more memory than the points. Answers OQ-176 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D225 | The chunk that gives a merged file its schema when the first chunks are not read | The first chunk whose points are read. It corrects D195, which names chunk 0: a chunk that `stop_if` stops before it is read gives the file no point, and so neither its attributes nor its scale. Answers OQ-177 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D226 | Pieces of an uncompressed LAS file | It is read by the million records, and the box of each piece is kept once its points were decoded, as for the chunks of a LAZ file (IO-49): 16 bytes for each, and later chunks leave out what lies beside them. Answers OQ-178 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D227 | When a chunk of an octree source is held against the limit of points | Of local sources while the run is planned, by the counts of their nodes as they are. Of remote ones then too, for a chunk that could reach the limit if its part of the box were four times as dense as the whole; for the others when their units are listed, where the error can come after files of other chunks were written (DM-12). To plan every chunk by its nodes would read the whole hierarchy of a large remote dataset first. Answers OQ-179 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D228 | How often the first bytes of a remote file are read again | Up to eight times for a new tag and eight for a new date of each open file, after which the one that keeps changing means nothing and the other still counts; and up to eight times for one attempt of an answer whose version no reading shows, which then fails as a server does that is busy (IO-9) and ends the run after the last attempt. A mix of two versions is never given without a word, and a balancer whose servers have a tag each costs few requests. Answers OQ-183 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D229 | What is compared of a remote file whose tag or date is another | Its length and its first 64 KiB. Where both the tag and the date are others with the same first bytes, or nothing came with them to compare, the run goes on with one warning for the file (`MayBeRewritten`): a file that was classified again in place has the same header. To end the run there would refuse archives whose servers have copies of different dates. Answers OQ-184 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D230 | How many local files are open at once | 96, and no more than the system gave once it refused one, until no local file is held any more (IO-5). That the program raises its soft limit when it starts, option (c), is for P2a-8b, before the first file is opened: a process that uses the library keeps its limits. Answers OQ-188 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D231 | A file whose number is another when it is opened again | The run ends with an error that names the file. Some file systems, FAT among them, may give a sound file another number; once that is seen in a run, option (b), its length and both its times, takes the place of the number. Answers OQ-189 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D232 | A local file that is written to while a run reads it | Its length and its time of modification are asked of the open file after the bytes of each read, and another one ends the run: whether a change is noticed does not depend on how many files are open. It takes at most 2 µs for each read. A file that was deleted or replaced while it stayed open is read to its end, since its bytes are those of one state. Answers OQ-190 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D233 | What `--threads` says beyond the threads available | The rules of `ncores` (EN-6): 0 is every thread available, and no more than these are used, with a warning, for a user who typed the number should know. More threads than the machine has would only cost memory, since the work is computation. Answers OQ-205 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D234 | In which form `lasr plan` prints | As `lasr info`: text for a person, whose layout is not specified, and an object with `--json`, whose members EN-17 gives. The text lists 20 chunks and counts the others, the JSON has all. Answers OQ-206 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D235 | The exit status of `lasr plan` for an error that shows while the units of a chunk are listed | 2, for it is an error of planning there, although a run meets it after its start and ends with 1. With `--keep-going` 1, with the chunk named and the plan of the others printed. Answers OQ-207 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D236 | The limits of `--memory` and `--io-concurrency` | `1M` at least, for less holds no unit of a real file and is most often a number without its suffix. A budget beyond the memory of the machine is taken with a warning. 1,024 requests at most, since each has a thread. Answers OQ-208 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D237 | A `write_las` to one file for the run to which no chunk gives a point | A file of 0 points, with the header and the CRS, whatever the reason: a file of an earlier run does not stay under the name as if it were the result. But no file, and a warning, when it has no point and a chunk failed (EN-44): the points that are missing may be all there were, and an empty file would say that there are none. A run in which no chunk comes to the stage, because `stop_if` stops each or the query meets no source, leaves the earlier file too, and warns. Answers OQ-199 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D238 | How the points of small chunks are compressed in one LAZ file | Each chunk of the run ends its own LAZ chunk, so that a chunk that fails can be taken back (D212) and every thread works alone. A run cut into very small chunks gives larger files, a quarter for chunks of 2,800 points, which the reference of the pipeline format is to say (P2b-4a). Answers OQ-200 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D239 | Whether `write_las` takes a scale | No key for it: a source of a coarser scale named first, or one file for each source, does it, and lasR has none. To be looked at again when somebody asks, since stages that read coordinates and copies that are exact to the bit depend on the scale (DM-14). Answers OQ-201 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D240 | Chunks that start together before anything is known of a source with a wrong and possible box | Neither of the two options: the chunks that keep the points of a source are held back until its first units are decoded and compared with the declared box, all but the one that decodes them. A benchmark tile whose box is widened by 5 km to each side took 2,578 MiB within a budget of 1,024 MiB, without a warning, and 833 MiB with the right box; a budget that a wrong header can exceed so far is none (EN-13). It costs a run the first units of each source, not a whole chunk as (b). Answers OQ-191 with option (c) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D241 | Pieces of the neighbours that a run by file with a buffer decodes more than once | As it is, until P2a-4h has measured it: sharing them holds the strips of a catalog in memory for a long way, and a first look at every file costs all runs. Answers OQ-192 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D242 | How many chunks run at once | Two for each thread (D214), until P2a-4h has measured it on a quiet machine, together with the memory for shared points: the number of units decoded again depends on both. Answers OQ-193 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D243 | Remote pieces that are read in several batches | Their bytes are fetched again by each chunk that needs them and whose points have been let go: files without a usable chunk table, and pieces of more than 64 MiB. The bytes of all other pieces are kept for every chunk (IO-12). Such files are rare, `refetched` counts what they cost, and to keep their bytes needs a cursor that takes them from outside. To be looked at again when such files turn up. | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D244 | When the progress of a run reaches 100 | After the files of `--result` and `--report` are written, and not at all when one of them cannot be, so that who waits for it finds them. A result or report that goes to a pipe or a device is written after it, since its reader decides when that ends. Answers OQ-211 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D245 | A chunk whose first file has its name when the second cannot get one | The chunk has failed, its first file stays, whole, and the entry of the chunk in the report names the files that were given their names. The file that it replaced is gone either way, and only the renaming itself can fail so late. Answers OQ-212 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D246 | The bytes read from local files in the report | `null`: nobody counts them. A counter that every thread writes to with every read waits until something needs the number. Answers OQ-213 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D247 | The exit status when a file of the run cannot be made | 1: the pipeline and the command line are right, and the same command may do another time, on a disk that has room. It is found before the first point is read (EN-48). Answers OQ-229 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D248 | A signal while a result, report or log waits for its reader | It ends the program at once with the status of the signal, and nothing more is written: whoever reads a pipe or standard output may never come. A log or a timings file whose reader is there and stops reading is the exception of EN-45: it holds the run until the second Ctrl-C. Every file of the run has its name by then. With files alone a signal after the last chunk changes nothing (EN-45). Answers OQ-230 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D249 | Which of several points at one place a triangulation keeps | The highest, and of equal ones the first: what `max` gives, and right for canopy models, the one use where it matters. For ground points it changes next to nothing: two of 523,664 share a place, at one height. Answers OQ-249 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D250 | The value of a point that no triangle holds, or whose cell has no data, in `transform_with` | That of the nearest vertex or cell with a value among those of the chunk, as in lasR, and a warning that counts the points for which another chunk could have given another value, by the rule of ST-11. The nearest vertex also serves a chunk whose ground points make no triangle; in one without any ground point `-` and `+` delete the points, as in lasR, with a warning (ST-13). Without a value, normalising would delete the points along the edge of every survey. Answers OQ-250 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D251 | What may follow a `transform_with` a matrix | A point belongs to the chunk that owned it before, stages of points follow freely while the matrix keeps distances in x and y, which with `check` false it need not, nor does a rotation that tilts (ST-14), and a stage that makes or reads a raster is refused at plan time unless the run has one chunk: with several, the grid of the run is not known before all points are turned. Answers OQ-251 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D252 | A chunk whose buffer is too small for its triangles | The need stays 20 as in lasR, and a warning counts the cells and points that are not sure, those that no triangle holds included, and names the option `buffer`; ST-11 says once when a place is sure. Nothing is missing beyond the box of the catalog, so that a run of one chunk over all of it has no such warning. Which these are can be told exactly, and a wrong height of 2.7 m may not pass without a word. Answers OQ-252 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D253 | The default buffers of terrain stages when the coordinates are not metres | They are metres and are converted by the unit of the CRS, 65.6 feet for 20 m. The numbers were chosen for metres, and too small a buffer gives wrong heights. A CRS without a known unit counts as metres. Answers OQ-253 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D254 | The mean and deviation of the distances in `classify_with_sor` | Over each chunk with its buffer, as in lasR, added in the order of the points. Over the run would need a second pass over all points. Answers OQ-254 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D255 | Which result of `classify_with_csf` is reproduced | That of lasR on one thread, bit for bit, for every thread count, with the loop on one thread as the reference of its tests. Answers OQ-255 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D256 | `classify_with_csf` in chunks | Each chunk has a cloth of its own, as in lasR, for version 1. The documentation of the stage says that classes along the edges of chunks can differ. Answers OQ-256 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D257 | The random numbers of `classify_with_ptd` | The generator and the two distributions of libstdc++ are written anew, so that classes can be compared with lasR's point by point. Answers OQ-257 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D258 | A raster file whose cells do not lie on multiples of its resolution | It keeps its own grid, in which `transform_with` looks points up. A stage that makes a raster out of it, `focal` or `pit_fill`, is an error at plan time in version 1, since a run has one grid for its rasters (DM-26 to DM-28). Answers OQ-258 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D259 | The triangulation | A port of lasR's patched delaunator and of its incremental code, with exact predicates and a rule for ties, so that one set of points has one triangulation in whatever order it comes. `spade` has no place for the rule, needs more than twice the memory, and brings a licence that is not on the list. Answers OQ-8 as recommended | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D260 | A cache of edge strips | Replaced by D301: P2a-4h built the sharing of units between neighbours for runs by file, within the bound of IO-50, before this was in `main`. It said: none, since it would save about 0.3 s of a tile whose ground takes many seconds to triangulate | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D261 | The cells that `pit_fill` removes along the edges of the data | As lasR, for version 1: with its defaults one line of cells along every edge, more with `dil_radius`, which at 2 took more than half of the cells of a raster of `max` at 1 m. The documentation of the stage warns, above all about `dil_radius`. That empty cells are left out of the means, and do not flag the heights beside them, may become a parameter later. Answers OQ-264 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D262 | Which results of `pit_fill` are no data | A result is no data when a cell that it was made from has none, a rule that does not depend on the chunk (V310). Answers OQ-265 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D263 | Cells that lie exactly on the circle of `focal` | As lasR's rounding to `f32` puts them, so that its rasters are met bit for bit. Answers OQ-266 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D264 | Even sizes of the windows of `pit_fill` | They are accepted, and 0 is refused. Answers OQ-267 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D265 | Infinities in a raster that is filtered | `focal` keeps them, `pit_fill` takes them for no data. Answers OQ-268 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D266 | The cells of a raster that is written one file for each chunk | Those of the chunk's own window, as lasR's files, which it equals cell by cell. A mosaic of them can differ from the merged raster along the edges of chunks, which the documentation says. Answers OQ-22 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D267 | The memory of the store of a merged raster | 256 MiB at most for each raster, a quarter of the budget for all of a run, and at least 2 MiB each. What does not fit goes to the scratch file. Answers OQ-239 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D268 | A point on the outer edge of a raster that rounding leaves outside | It is in the last row or column, on each of the four sides, when it lies less than 1e-6 of a cell beyond the edge. No point is lost by where the origin lies. Answers OQ-240 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D269 | A chunk that fails with `--keep-going` after some of its batches were merged into a raster | With `--keep-going` the patches of a streaming chunk are gathered and merged once, when nothing of it can fail any more, and their memory counts in its estimate (EN-13), so that a failed chunk leaves nothing. Without it a failure ends the run, and batches are merged as they come, so that a streaming chunk holds no window (EN-27). Answers OQ-241 with neither option alone: (a) with `--keep-going`, (b) without | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D270 | The cell of a point on the outer east or south line of the data in `filter_grid` and `sampling_pixel` | A cell of its own beyond the line, whatever else is read: the rule does not depend on the chunk or on the extent of the run. A tile whose south edge lies on a line keeps up to one point more for each column than in lasR, which the documentation says. Answers OQ-269 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D271 | The random order of the sampling stages | One seed for the run, mixed with the place of the stage in the pipeline, never with the chunk, so that all chunks agree on a voxel that they share, and two sampling stages in a row do not draw the same ranks: with one seed for both a lone point won 393 of 20,000 times, where another seed gave 10,065. The rank is made of the place of the point in a way that a change of scale or offset without loss (DM-14) keeps. `shuffle_size` 0 is the order of the cloud, any other number a random order of all points, reading (i). Answers OQ-270 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D272 | The buffer of `sampling_poisson` | 5 distances in a random order, 1 in the order of the cloud, with a warning for a run of several chunks in the order of the cloud, whose result depends on the chunks whatever the buffer. Answers OQ-271 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D273 | What `filter_grid` does with the points that its filter leaves out | They go, as in lasR at the reference commit; the manual says otherwise. Answers OQ-272 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D274 | The side of the cells of `sort` without a unit of length | In a geographic CRS 0.00045 degrees, 50 m along the equator; without a CRS or with an unknown unit metres are assumed, reading (i). It changes the order of the points and nothing else. Answers OQ-273 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D275 | How the bands of a raster lie in its file | Each band in tiles of its own: a program that shows one band of many reads its tiles alone, and tiles of no data are left out band by band. Answers OQ-244 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D276 | What else goes when a raster is replaced | The `.aux.xml`, `.ovr` and `.msk` beside it, as in GDAL and lasR, but never an input of the run: overviews and masks of the old raster would be shown for the new one. Answers OQ-245 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D277 | GeoTIFF keys of a LAS file that do harm in a raster | Key 1025 is written as 1, for 2 moves the raster by half a cell in GDAL; damaged keys give way to the code when they hold one, else to nothing, with a warning. Answers OQ-246 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D278 | The revision of GeoTIFF keys that are copied | 1.1 when key 4096 holds an EPSG code, so that GDAL shows the vertical CRS without being asked. The codes of GeoTIFF 1.0, 5101 to 5106, 5109 to 5112 and 5171, keep their revision, for GDAL loses them at 1.1; they are not replaced by the codes of today, which would change what the source says. Answers OQ-247 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D279 | The level of Deflate for rasters | 6, GDAL's default. P2b-4 measures the whole run. Answers OQ-248 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D280 | The unit that `info` prints when the CRS gives none | `units`: the file does not say, and an area in square degrees is none in square metres. Answers OQ-224 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D281 | Which triangles points on one circle get | Those that the coordinates give, the first point by X and then Y being joined to the others: all squares of a grid are cut the same way, and a chunk agrees with its neighbour. Answers OQ-274 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D282 | Points whose scales of X and Y differ in a triangulation | The test of the circle takes the ratio of the scales rounded to 22 binary digits, exact for all decimal scales in use; a ratio of 2²² or more is an error. Answers OQ-275 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D283 | A triangle over the cells of a chunk that points beyond its buffer may change | It is used, and one warning for the run counts the chunks, says that the result may differ there from that of one chunk, and names the option `buffer`. No value would leave holes where lasR has none, and reading more has no bound. Answers OQ-276 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D284 | A point on the side between a frozen triangle and one that is not | It is refused, as in the frozen triangle, whichever of the two is found first. lasR takes it when it finds the other one first, and then splits the frozen one (V321). Answers OQ-279 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D285 | The outer square of the incremental triangulation | At the ends of the numbers that can be stored, so that the triangles depend on the points alone. At steps of 1 mm a side of the hull of 1 km can lose slivers of up to some 0.12 m; a point on the last step is refused, which the stage reports. Answers OQ-280 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D286 | The order of points at one height where it decides the result | `spikefree` takes them by X, then Y, then the place in the cloud, so that its surface is a function of the set of points. `classify_with_ptd` takes them in lasR's order, for its classes are compared with lasR's point by point, and in another order lasR itself changes 1 ground point in 27. Answers OQ-281 with option (b) for `spikefree` and (a) for `classify_with_ptd` | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D287 | Which of several vertices or cells equally near a point gives it its value | That of the smaller X, then of the smaller Y, as QR-13 settles circles: a rule by the number of the point would depend on the chunk. The specification did not say | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D288 | What a radius of a neighbourhood is | The radius, in the unit of the coordinates. lasR hands it to its index as a squared one, so that 20 looks 4.47 far (V305): what a user of lasR wrote as r is √r here, which the documentation of each such stage says, and a run warns of once. Answers OQ-259 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D289 | In which numbers distances between points are compared | In the stored integers, so that ties and points at the radius are the same on every machine and in every chunk. Answers OQ-260 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D290 | A point exactly at the radius | It is outside: circles and spheres are open, boxes and triangles closed. Answers OQ-261 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D291 | An `m` of `classify_with_sor` that is no whole number | It is used as given, where lasR cuts it (V349). lasR's builders write whole numbers, for which both are the same. Answers OQ-311 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D292 | A point of `classify_with_sor` with fewer than `k` neighbours | The mean over those there are; a point that has none is not judged. lasR then classifies nothing, without a word (V350). Answers OQ-312 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D293 | The first file of a VPC whose header cannot be read when a stage needs its CRS | An error before the run that names the file, as for every source that the plan has to open. A run without the CRS would write files without one. Answers OQ-225 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D294 | What `info` prints for the chunks of a grid or of a query | The source, for each chunk, so that chunks of one file print the same text. lasR prints the box of the chunk with the count of whole files, whose density is wrong (V277). Answers OQ-226 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D295 | How GeoTIFF files are read | By a reader of our own for the header, the directory and the tables, with `miniz_oxide` for Deflate, `weezl` for LZW and `ruzstd` for ZSTD; the crate `tiff` is not used. Without its native feature `tiff` does not unpack ZSTD, which lasR's own rasters are written with, so that the tiles of the commonest files would need a second path beside it, with the predictors, the bands and the byte orders done again. One path serves every compression, checks each length of a file before anything is allocated (QR-8), and reads the tables in pieces. The cost is some 2,100 lines to keep, comments included, which GDAL's files and a fuzz target test | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D296 | The order in which the points of a COPC file are written | By the keys of the nodes, as FX-16 reads them, for every run: one order for COPC and EPT, whichever program wrote the file. lasR writes them as they lie in the file (V283); the points are the same. Answers OQ-234 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D297 | The chunk that is refused for an EPT tile whose GPS times have another encoding than the dataset's | Every chunk that gives the file a point and for which a point of such a tile was read, also when a stage dropped the tile's points before `write_las`. The error names the tile, and `gps_time_type` writes the file. Answers OQ-235 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D298 | When a job looks at X and Y before it decodes a piece whose box is not known | When the chunks that the piece is decoded for take less than 0.4 of the area of the file, and at every eighth piece alone once the looks in vain lead by four. Reading few attributes can cost some 20 % more where about half of the looks pay; squares of 20 m took 403 s of CPU time in place of 469. Answers OQ-220 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D299 | How many units of a chunk that is beyond the budget are in work at once | As many as take an eighth of what the rest of the chunk takes. Such a chunk holds its points whatever it does, and one unit after the other took three times as long with the same peak. Answers OQ-221 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D300 | How many sources a window of the plan has | 128, until a catalog of many large files is measured. Small files in long rows are decoded up to three times, for the same CPU time. Answers OQ-222 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D301 | Whether runs by file with a buffer share the units of neighbours | They share, within the bound of IO-50, which is reserved from the budget of such runs. Follows D241, which left it until it was measured. Answers OQ-223 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D303 | What `load_matrix` adds to the result of a run | The bare matrix, four rows of four numbers, as lasR, so that a program that reads lasR's result reads this one. Answers OQ-289 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D304 | When a chunk waits for the first units of a source whose box may be wrong | Only where the points that it might keep do not fit the budget, not always, as D240 had it: with the wait for every chunk one tile by a grid took 21 s in place of 14 to 15, and 10,000 small files 72 s in place of 12. Answers OQ-294 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D305 | A file that is neither sorted nor mixed, whose first units say nothing of a wrong box | It is left: chunks that start before more is known count too little, and the run can go beyond its budget. Looking at units spread over every file costs large and remote ones a round trip, until such a file is met. Answers OQ-295 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D306 | Where the coarse cells of `spikefree` begin | At the corner of the box of the whole run, which the stage gives to every chunk: one chunk gives lasR's surface, and several give the same one, where lasR starts anew in each chunk (V339). Answers OQ-302 with option (c) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D307 | The buffer that `spikefree` asks for | 20 m, as `triangulate`, not lasR's 2: in chunks of 100 m 866 cells of 327,184 are then no longer more than 1 m off, but 142. The documentation says that a larger buffer brings a run in chunks closer to a run in one. Answers OQ-303 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D308 | The order of points at one height in `spikefree`, once more | By a number that mixes X and Y, then by X, Y and the place in the cloud, in place of X, then Y (D286): still a function of the set of points, without a special case for flat ground, which can take 22 s for 1,000,000 points in the order of D286, and as close to lasR. Answers OQ-304 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D309 | A need in metres where the CRS is geographic | It is converted with 111,320 m for a degree of latitude, and for longitude with that times the cosine of the latitude farthest from the equator in the box of the run, 89 degrees at most; one width serves both axes, the larger of the two. As a number of degrees 20 m would make every chunk read the whole run. Answers OQ-320 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D310 | `transform_with` a raster or a triangulation of the chunk that was made before a matrix moved the points | An error at plan time that names the three stages: the heights that come out would mean nothing. lasR takes it without a word (V357). A raster file is not concerned. Answers OQ-321 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D311 | Parameters of `classify_with_csf` that make no sense | A `time_step` of 0 or less and a `class_threshold` below 0 are errors before the run; a `class_threshold` of 0 is taken. lasR takes them all. Answers OQ-284 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D312 | A coordinate that is NaN or infinite, for `classify_with_csf` | An error that names the point: the scale or offset of the file is damaged, and nothing else would say so. Answers OQ-285 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D313 | The marks that lasR's search for heights leaves on the cloth | They stay as in lasR, bit for bit being the measure of this stage (D255), though they look like a flag that was not put back. Answers OQ-286 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D314 | NaN in a raster file whose no-data value is another number | The reader gives the NaN that is in the file, as lasR does. What a stage does with it is said by the stage (P3a-4). Answers OQ-297 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D315 | A valid cell of exactly -9999 in a file whose no-data value is another | It becomes no-data, as in lasR, without a message: heights and other measures do not reach it. Answers OQ-298 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D316 | A raster whose CRS is only in a file beside it | The reader takes the CRS from the `.aux.xml` that `write_raster` writes (IO-56), so that lasr-rs reads its own rasters whole: `load_raster` compares the CRS with that of the points. A world file is still refused. Answers OQ-299 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D317 | The raster of a run whose every chunk `stop_if` stopped before the stage | No file is written, as for `write_las` (ST-9). Answers OQ-315 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D318 | The extension of a raster that is no `.vrt` | Only `.tif` and `.tiff`; any other is refused before the run. A pipeline made for lasR that names another meant another format. Answers OQ-316 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D319 | A run with `--keep-going` in which chunks failed and no other gave the raster a value | No file is written, an earlier one stays, and a warning says so, as OQ-199 for `write_las`: a raster of no-data could not be told from that of a place without points. Answers OQ-317 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D320 | How the classes of `classify_with_ptd` are compared with lasR's | The limit of 1 in 1,000 points holds for ground and outliers together. Which of them are outliers is compared one by one only on points of which none lies on a side of a triangle: elsewhere lasR's choice follows the order of its lists (V344), and with another compiler lasR differs from itself on two of three clouds. This is weaker than the exit was, which asked for all but 1 of 100 outliers on real clouds. On points at regular places the limit does not hold, and through the ground points the other outliers move the surface from lasR's by some centimetres on average and by up to 4 m at single places (V344, `docs/benchmarks.md`). Answers OQ-306 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D321 | A NaN in a raster file, for a stage that takes a value of it | It is no data, whether or not the file names it: the point takes the nearest cell with a value (D250). Files that hold NaN without saying so are common, and no height is meant by it. The reader keeps it (D314). Answers OQ-322 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D322 | How many threads one cloth of `classify_with_csf` may use | The threads of the pool divided by the chunks that run side by side, at least one, so that a run of one chunk uses them all. Threads that work on one cloth wait for each other: four cloths side by side on 8 threads took up to three times as long as with one thread each. The classes do not depend on it, only the time | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D323 | The buffer of a stage of cells behind a matrix that turns | A need of whole cells or voxels, as those of `sampling_voxel`, `sampling_pixel`, `filter_grid` and `classify_with_ivf` are, grows by √2 where the matrices before the stage turn the points by another angle than a multiple of 90 degrees. A turn keeps distances, as D251 has it, but the buffer lies along the axes of what is read and the cells across them: `Topography.las` turned by 45 degrees in 36 chunks with cells and a buffer of 5 m had 78 cells with core points that lacked points, and none with 7.07 m. The need of a stage says whether it is one of cells. | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D324 | The area of `summarise` behind a matrix | The area of the core regions times the absolute determinant of the part of the matrices that maps x and y: a scale changes the area and the densities, a turn neither, and one that tilts gives the area as seen from above. The box around the turned region, which lasR takes, holds places that were never read (V359). | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D325 | The points on the outer edges of the cells of `spikefree` | The kernel takes the box of the run, not its corner alone, and a point on the south or east edge belongs to the last row or column, as in lasR and in a raster of the run (V287). The edges of a chunk change nothing, so that the cut does not matter. In a cell of its own such a point looks like sparse cover and freezes large triangles: 4 of 14,400 cells differed, by up to 5.7 m, with 48 points on these edges. Adds to D306 | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D326 | What the allocator of the system keeps of freed memory beside the budget | Nothing for now, in place of what D223 foresaw. With a budget of 4 GiB, 12 runs over the four benchmark tiles by a grid of 250 m peaked at 1,579 to 2,572 MiB, far below the limit of QR-7. What is kept beside the budget grows with the threads and little with the budget: 337 to 652 MiB with 8 and 16 threads and 1 GiB, 522 to 1,128 MiB with 4 GiB; so a run goes beyond a small budget with many threads, by up to a third of 1 GiB, and the specification and the README say so. Thresholds of 128 KiB hold the budget and cost 3 to 12 % of the CPU time, `malloc_trim` each 100 ms doubles the system time, and half as many arenas as threads lower the peak by about an eighth with 16 threads and by nothing certain with 8. The machine was under a load of 46 to 150: the arenas are measured again on a quiet one, and taken up if they cost no time Answers OQ-296 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D327 | A VRT after chunks failed with `--keep-going` | It lists the files of the other chunks, and a warning says which are missing. When no chunk has a file, no VRT is written and an earlier one stays. Answers OQ-318 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D328 | When the files that a VRT lists get their names | Together at the end of the run, the VRT last, so that a reader never finds a VRT that shows old and new files together. For that an older VRT of the same name is taken away before the first of the files that it may list is replaced: a run that is killed among the renames, or whose rename fails, then leaves no VRT, and in the second case the error says how many files are new. Where nothing was replaced yet, the older one is put back. A run that is stopped leaves none of them, and the disk needs room for the old and the new files. Answers OQ-319 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D329 | Whether `classify_with_sor` keeps a chunk from being cut by the automatic split | It is cut like others: with chunks of any kind the threshold is that of each, and a whole EPT dataset as one chunk may not fit in memory. The split target is a fixed number of points, so the classes are the same on every machine. The text on the stage for users says that the size of the chunks takes part in the threshold. Answers OQ-313 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D331 | The outermost cells of the window of a chunk that another stage reads | They are there, as in lasR, also those that hold a part of their points alone, and the window tells which cells are complete. A value that comes from another cell is used and counts as not sure in the warning of ST-13: without it the nearest complete cell would be farther away and no surer. Answers OQ-342 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D332 | Where the cloths of `classify_with_csf` hang in a run of several chunks | As in lasR, each at the lowest point of its chunk, and D256 stands. One start and one grid for all make chunks agree with each other, but no nearer to the ground (15,510 points of `Topography.las` off the classes of the file against 14,036), and bring what a chunk alone does not have: the start hangs on the Z of every header and on every noise point of the catalog, a lower tile changes classes elsewhere, a far start uses up `iterations` and takes twice the time. The documentation gives the figures. Answers OQ-287 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D333 | A chunk that the automatic split cuts, for `classify_with_csf` and `classify_with_sor` | It is cut, and one warning for the run names the stage and says that each piece has a cloth, or a threshold, of its own; `lasr plan` gives the same. The description of a stage says that its result depends on the extent of the chunk. For `classify_with_sor` this adds the warning to D329. Answers OQ-288 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D334 | The oldest glibc that the binaries of a release for Linux run with | 2.35, by building on Ubuntu 22.04. Users of older systems, RHEL 8 and 9 among them, build from source, as the README says. A build in a container of an older system follows when somebody asks for it. Answers OQ-330 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D335 | Whether the binaries of a release are signed | They are not, and the README says what to do on macOS and Windows. A certificate costs money each year and is the owner's to buy. Answers OQ-331 with option (a) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D339 | The buffer of a chunk whose pipeline has several stages in a row that look at neighbours | The sum of what the stages need, not the largest as in lasR, so that the last of them sees points that the earlier ones have judged with all their neighbours. On `Topography.las` in chunks of 47 m, `sampling_pixel` and then `classify_with_ivf` give the 3,358 points of one chunk with the sum and 3,355 with the largest. It costs more points to read, never fewer: a larger `buffer` of the user still counts (EN-15). Where a stage takes a product that has a need and there are such stages before it, the larger of the two is added and not both: the product was made of their points (EN-15). Answers OQ-325 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D340 | The cells at the rim of a circle query, for the stages that keep, drop or judge points by cells | Query chunks ask for the diagonal of a cell, not its side, so that every cell that holds a point of the query is whole (FX-17, V363). A point that is missed there changes which points are kept or how they are classified, not the value of a cell that the query cuts anyway. D143, the owner's decision of 2026-12-22 for the cells of `rasterize`, stands and is not touched. It costs more area to read, 5 to 24 % in the cases of OQ-94; for these stages, computed from the needs, 5 % for a radius of 15 m and cells of 1 m, 4 % for 100 m and 5 m, and 10 % for `classify_with_ivf` with 15 m and 1 m. Queries of rectangles ask for the same | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D341 | A name of no attribute in `remove_attribute(s)` or `keep_attributes` | One warning for each such stage, which names it and the names, and what the points have that is likely meant: the name under which an attribute of that name is carried, or the full name of a short one; the result stays that of lasR. A name that some source has or an earlier stage adds is no mistake, and no header is read to find out. Where descriptors were not read, the error of D210 stays. Answers OQ-332 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D342 | How far a vertex stands out before `classify_with_ptd` calls it an outlier | 0.75 m, converted by the unit of the heights: that of the vertical CRS where it is known, else that of the coordinates, else metres, as D253 does with the needs. In metres nothing changes. In feet the bare 0.75 of lasR takes a third of the ground of `Topography.las` for noise. Answers OQ-307 with option (b) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D343 | `classify_with_ptd` and `classify_with_csf` on geographic coordinates | An error at plan time that names the stage and the CRS, and says that the points must be projected first, or the right CRS set when the declared one is wrong. With X and Y in degrees and Z in metres every slope is almost upright, and the classes mean nothing without a sign of it. Without a CRS the coordinates count as metres, as elsewhere. Answers OQ-308 with option (c) | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D345 | Which of several points with the same value a cell keeps | The first in the order of the catalog: the source, then the place in it, whatever chunk looks. Chunks by file, each of which reads its own file first, thus keep the same point as one chunk, and one chunk keeps lasR's. Before, each kept that of its own file, and a cell across the edge of two files two points: overlapping halves of `Topography.las`, `sampling_pixel` at 5 m with `min` of `ReturnNumber`, kept 3,652 where one chunk keeps 3,042, and `MixedConifer.las` in two tiles, `filter_grid` at 20 m with `min`, 28 against 25. A loaded chunk with such a stage has its points in that order (EN-26), so that it holds for a `shuffle_size` of 0 and behind a `sort` too | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D346 | A point whose cell a raster file has and the window of its chunk has not (EN-33) | It takes its own cell, as in lasR, which holds the whole raster. The window goes by the declared boxes, so points can be beside it when a header declares too small a box (DM-24), and when a stage changed Z before a matrix that tilts. The cells that these points are in, and those whose centres are around them, are read before the stage gets the points, in parts, and count in the chunk. The value of a neighbour (D250) is for a point beside the raster or whose cell has no data, never for one whose cell was not read | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |
| D350 | The strips and tiles of a compressed raster file that a run keeps unpacked (EN-23) | What one row of chunks meets, for all files together up to an eighth of the budget, also beyond 256 MiB; with less, the strips are gone before the next chunk of the row asks for them. With 64 MiB a run took 160 s and not 5 s, and fetched 4.4 GB of a remote file of 269 MB. Where that has no room, `lasr plan` and `lasr run` warn and name the budget that would do. Chunks by file or by query have no rows, and what they need follows from their order: files down the columns of a grid need the strips of a whole column, those along its rows the strips of one file. It is as much as leaves a tenth to be unpacked again, and there is no warning when no more than that is. The chunks that run at once count, two for each thread (D214), also of a grid, which gets a row at least: with what does for one chunk after the other, up to 40 % came again. The tenth holds while no chunk takes far longer than those beside it, which the plan cannot tell. Cells beside the window (D346) get no warning: a chunk reads each strip and tile that its points lie in once, and that is what it takes, 549 MB for 3,000 points scattered over a remote file of long strips | Main session, 2026-12-24, on the owner's delegation of 2026-12-23 |

## 2. Terms

- **Source**: one input dataset: a LAS or LAZ file, a COPC file, or an EPT
  dataset (`ept.json` and its directory). A source can be local or remote.
- **Catalog**: the ordered set of sources of a run, with their bounds, point
  counts, schemas and CRS.
- **Chunk**: the unit of work of a run. A chunk has an index, a name, a core
  region, a buffer width, and the list of sources it reads.
- **Core points**: the points a chunk owns. A point that the run processes is
  a core point of exactly one chunk, except that two queries which overlap
  each own the points of their overlap.
- **Core region**: the area of a chunk: the declared bounding box of its
  source, a grid cell, or a query shape.
- **Buffer**: a strip around the core region. Buffer points are read so that
  algorithms see their neighbourhood, but they belong to another chunk.
- **Read unit**: the smallest piece a source can be read in: a range of
  records of an uncompressed LAS file, a LAZ chunk, a COPC node, an EPT tile.
- **Batch**: the decoded points of one or several read units, in columns.
- **Stage**: one step of a pipeline.
- **Product**: something a stage makes for other stages to use: a raster, a
  triangulation, a transformation matrix, a set of features.
- **Sink**: an output file, or a set of output files, that a stage writes to.
- **Piece**: the part of an output produced by one batch or one chunk. Sinks
  assemble pieces in a fixed order.
- **Run**: one execution of a pipeline over a catalog.

## 3. Architecture

Five crates in one Cargo workspace:

```text
lasr-cli      command line, exit codes
lasr-engine   pipeline model, JSON, planner, scheduler, stages
lasr-algo     algorithms, filters, metrics and spatial indexes working on columns
lasr-io       byte sources, I/O scheduler, point formats, GeoTIFF, vectors
lasr-core     schema, columns, point cloud, regions, raster grid, CRS, errors
```

- **AR-1.** Dependencies point downwards only: `lasr-core` depends on no other
  workspace crate; `lasr-io` and `lasr-algo` depend on `lasr-core`;
  `lasr-engine` depends on the three; `lasr-cli` depends on `lasr-engine`.
- **AR-2.** `lasr-algo` MUST NOT perform I/O and MUST NOT depend on `lasr-io`.
  An algorithm is a function of columns, indexes and parameters. This keeps
  algorithms testable and benchmarkable without files.
- **AR-3.** `lasr-io` MUST be usable on its own as a library to read and write
  the supported formats.
- **AR-4.** Network access is behind the Cargo feature `remote`, on by default.
  With the feature off, the workspace contains no native code. This is a
  statement about product builds, the libraries and the binary: the tests of
  `lasr-io` build the TLS crypto provider for their test server whatever the
  features, since Cargo has no optional development dependency.
- **AR-5.** Calls to the operating system that the standard library does not
  offer (memory available and used, what a control group leaves, the signals
  that ask a program to stop, what tells one file from another) live in one
  module, `platform`, of `lasr-engine`.

## 4. Data model

### 4.1 Attributes and schema

A schema is an ordered list of attributes. An attribute has a name, a storage
type, a scale, an offset and a description. The value of an attribute is
`offset + scale × stored`, as in lasR.

- **DM-1.** Storage types are `u8`, `i8`, `u16`, `i16`, `u32`, `i32`, `u64`,
  `i64`, `f32`, `f64`, and fixed-width opaque bytes.
- **DM-2.** The canonical attribute names are lasR's:

| Name | Storage | Notes |
|---|---|---|
| `X`, `Y`, `Z` | `i32` | Scaled, see 4.3 |
| `Intensity` | `u16` | |
| `ReturnNumber`, `NumberOfReturns` | `u8` each | Unpacked from the LAS bit fields: 0 to 15 for formats 6 to 10 (lasR maps values above 7 to 6 or 7, V29) |
| `Classification` | `u8` | For formats 0 to 5 the three flag bits are split off |
| `UserData` | `u8` | |
| `ScanAngle` | `i8`, scale 1 (formats 0 to 5) or `i16`, scale 0.006 (formats 6 to 10) | Reads as degrees in both cases |
| `PointSourceID` | `u16` | |
| `gpstime` | `f64` | Formats that have it |
| `ScannerChannel` | `u8` | Formats 6 to 10 |
| `R`, `G`, `B`, `NIR` | `u16` each | Formats that have them |
| `ScanDirectionFlag`, `EdgeOfFlightline`, `Synthetic`, `Keypoint`, `Withheld`, `Overlap` | one bit each | Packed in one `u8` column |
| extra-bytes attributes | per descriptor | See DM-3 |

- **DM-3.** An extra-bytes descriptor of type 1 to 10 makes a typed attribute.
  Its scale applies only when option bit 3 is set, else the scale is 1; its
  offset only when bit 4 is set, else 0. Descriptors of type 0 or 11 to 30, and
  bytes of the record that no descriptor covers, are carried as opaque bytes
  and written back with their descriptors unchanged (IO-23). Since v0.23 lasR
  skips them when it reads (lasR issue 320) and writes neither the descriptors
  nor the bytes; until then it aborted (V43, D26). No-data values are not
  interpreted. An unsigned 64-bit value is read as `u64` (lasR reads those from
  2^63 on as 0, V46). The descriptors are those of the extra-bytes
  variable-length records, each cut into its own whole descriptors and read one
  after the other, as LASlib reads them; those of the extra-bytes extended
  records, read the same way, only when no variable-length record holds a whole
  descriptor (D38; LASlib lets those of each extended record replace the
  descriptors read before it, V71). They follow one another from the first
  extra byte, each of the size LASzip gives it (`LASattribute::get_size`): the
  options byte for type 0, two or three elements of the type for 11 to 30, and
  the same rule for the reserved types above 30, which are carried as opaque
  bytes too. A descriptor of type 0 of no byte describes nothing and is left
  out with a warning. A typed attribute that the records do not hold whole is
  kept and reads as 0, as in lasR, within the limit of IO-24
  (`malformed_extrabytes.las`); the bytes after the last descriptor that the
  records hold whole are bytes that no descriptor covers. An opaque attribute
  takes the name of its descriptor; bytes that no descriptor covers take the
  name `extrabytes_<k>`, `k` their first byte among the extra bytes, made
  unique with underscores: a generated name is none that a descriptor of the
  file has, before or after, so that it never displaces an attribute. At most
  the first 5,461 descriptors are read (IO-33, D166); the bytes that the others
  describe are carried as those that no descriptor covers, in one attribute
  from the first of them on, with one warning for the file that counts the
  descriptors and names that attribute, or says that the records hold no byte
  of them. An extended record of descriptors that is too long to be read
  (IO-33) ends them too: what lies behind the bytes it describes is not known,
  so the descriptors of later extended records are not used. The first
  attribute of a name is read; a later one of the same name, one without a
  name, and one named as any canonical attribute or flag of DM-2, whether the
  point format has it or not, are carried as opaque bytes with their descriptor
  under such a name, with a warning (D34; lasR loses or overwrites values,
  V67). An attribute named as an alias of appendix A is carried under such a
  name too, `k` being its own first byte, and keeps its type, its scaling and
  its values (D120, V155), also when another of the same alias was read before
  it (D127); one warning gives the names that the first 16 are carried under,
  says which are opaque bytes, and counts the others. It is written back under
  the name it has in its file, as the others are with their descriptors, so
  that a file read and written again reads the same. A descriptor of type 1 to
  10 whose scale is 0 or not finite, or whose offset is not finite, is carried
  as opaque bytes with its descriptor, with a warning (D35; lasR reads the
  offset for every value, V68).
- **DM-4.** Wave packet fields are not read. A file of format 4, 5, 9 or 10 is
  read as format 1, 3, 6 or 8, as in lasR.
- **DM-5.** lasR's aliases (appendix A) are accepted in conditions and in
  metric names. Stage parameters that name an attribute (`use_attribute`,
  `attribute`, `name`, `names`, `keep`, `store_in_attribute`) take the exact
  name, as in lasR. An alias always means its canonical attribute: no
  attribute read from a file has the name of one (DM-3, D120). Names are
  compared exactly, letter case included.
- **DM-6.** Reading an attribute that the schema does not have yields 0, as in
  lasR, and MUST produce one warning per run and attribute. So does reading
  one of opaque bytes in a condition or a metric, which has no value: lasR
  does not load it (DM-3), and reads 0 as well. The metric `count` reads no
  attribute, and warns of none. Of a source with extra-bytes descriptors that
  were not read (D166), an attribute that is not there may be one of these:
  naming it is an error at plan time, unless the name is that of a built-in
  attribute or its alias.

### 4.2 Point cloud in memory

A point cloud holds the points of one chunk as one column per attribute.

- **DM-7.** All columns have the same length. `X`, `Y`, `Z` are always present.
- **DM-8.** A point cloud carries, beside its columns: the coordinate scale
  and offset (4.3), the CRS metadata (4.7), a `buffered` bit per point, and
  the header fields needed to write the points back (GPS time type and whether
  its points have GPS times, whether the return numbers are synthetic,
  creation date, project identifier (GUID) and file source ID, which D16
  writes back for a by-file chunk, and the records that are passed through,
  IO-23).
- **DM-9.** The schema of a chunk is the schema of its first source: its own
  source for a by-file chunk, else the first in catalog order of those that
  give it more than buffer points, by the boxes known before reading and the
  edges that belong to the chunk (DM-20 to DM-22, D193); in a run that writes a
  merged file, that of the first chunk that is read for every chunk (D195,
  D225). It is cut to the attributes that the run reads (EN-11), and what is not
  read is not checked (D194). A source that lacks an attribute of that schema
  yields 0 for it. An attribute that only other sources have is dropped, with one
  warning per attribute and run. A built-in attribute that another source
  stores with another type, scale or offset (`ScanAngle` as `i8` degrees in
  formats 0 to 5 and as `i16` steps of 0.006 degree in 6 to 10) is converted to
  the storage of the chunk's schema when it is decoded, rounded to the nearest
  value, halves away from zero, as IO-25 rounds a value written into a field; a
  value that does not fit is an error that names the source, the attribute and
  the value. Attributes are the same when they have the same name; an
  extra-bytes attribute with a generated name (DM-3) is matched by the name
  that it has in its own file, the first of that name with the first, and takes
  the name that the first source gives it; one without a name of its own, and
  bytes that no descriptor covers, by their place among the extra bytes (D125).

  A source of which a chunk takes only buffer points cannot stop a run for an
  attribute that nothing looks at (D193). These rules hold for it in the
  attributes whose values of buffer points something uses: the filter and the
  flags of the reader, which are tested on buffer points after the conversion,
  the conditions of the stages, and what the stages read; and in every one when
  buffer points are written (`keep_buffer`, IO-53). Another extra-bytes
  attribute of it that does not fit reads as 0, with one warning per attribute
  and run, and so does, without one, a value of a built-in attribute that does
  not. When such a source gives the chunk a point of its own after all, outside
  the box it declares (DM-24), what does not fit is the error that it is of any
  other source.

  A warning says whether points of a chunk lose the attribute or, by the boxes
  known before reading, buffer points alone, and each of the two is given once
  per attribute and run, so that the harmless one never hides the other. The
  names of what a run reads are those of the first source: an attribute that
  has a generated name in a later one, and no counterpart in the first, is
  looked at only when the run reads every attribute that it does not remove
  first, as it does for `write_las` (EN-11, D194).

  A typed extra-bytes attribute that another source stores with another type,
  scale or offset is converted only where the headers show that no value can
  change; otherwise it is an error that names the source and the attribute
  (D184). No value can change when both of these hold:

  - the scale and the offset are the same numbers, one that is not set being 1
    and 0 (DM-3);
  - every number of the type of the later source is one of the type of the
    first: an unsigned integer into a wider integer, signed or not; a signed
    integer into a wider signed one; `u8`, `i8`, `u16` or `i16` into `f32` or
    `f64`; `u32` or `i32` into `f64`; `f32` into `f64`, where infinities stay
    what they are and a NaN stays a NaN. Not so a signed integer into an
    unsigned one, any type into a narrower one or another as wide, `u32` or
    `i32` into `f32`, `u64` or `i64` into `f32` or `f64`, `f64` into `f32`, and
    a floating-point type into an integer.

  Then the number that is stored stays the same, and with it the value of DM-3.
  Two sources of one type but of another scale or offset are therefore an
  error, also where the numbers at hand would fit. The no-data values of the
  descriptors are not compared and decide nothing: lasr-rs does not interpret
  them (DM-3), a no-data value is converted as the number it is, which these
  conversions keep, and a file written from several sources declares none for a
  typed attribute (IO-23).

  Opaque bytes have no value that could be converted. Each keeps its place in
  its attribute, and what does not fit the first source is an error that names
  the source and the attribute (D179): an opaque attribute with a descriptor
  whose descriptor in the other source gives another type, whatever its width,
  such as two `u32`, or two `u16`, for two `f32`, or the same type with another
  scale or offset, or that has none there (D185); an attribute that is typed in
  one of the two sources and opaque in the other; more opaque bytes in an
  attribute than the first source has; and bytes that no descriptor read covers
  where the first source has none, which are not dropped as an attribute with a
  name of its own is. Where the later source has fewer, zeros follow, but only
  for bytes without a descriptor and for undocumented bytes (type 0), which
  count as bytes without one here; beside bytes without a descriptor they are
  an error, as every descriptor that only one of two sources has (D196). So are
  extra bytes without a name that have none at their place in the first source.
  The scale and the offset of a descriptor are those of each of its elements,
  one that is not set being 1 and 0; type 0 has none.

  The errors of extra bytes come before anything is written: the catalog has
  the header of every source. Of an EPT dataset it has that of the probe tile
  alone, and a tile that differs is refused when it is read (IO-40). Bytes
  whose descriptors were not read (D166) are an attribute without a descriptor:
  sources that differ only in those descriptors have one schema, and a file
  written from several names none of these bytes (D174, IO-23). So with the
  tiles of an EPT dataset, which are several files: that they have one schema
  (IO-40) does not say that such descriptors agree.
- **DM-10.** A stage that removes points marks them; the engine compacts the
  columns when the stage returns. Spatial indexes built on the cloud are
  invalidated by compaction, by sorting, and by any change of coordinates.
- **DM-11.** Algorithms access columns as typed slices. No per-point dynamic
  dispatch is allowed in a loop over points; a generic attribute is converted
  to `f64` in blocks.
- **DM-12.** A loaded point cloud and a batch hold at most 2³² − 1 points, so
  indexes fit in `u32`. The planner refuses, before reading, a loaded chunk
  whose estimate exceeds this, and the check is repeated when the cloud is
  assembled. A chunk whose local sources have more points together is looked at
  while the run is planned, by its units. For one of remote sources with an
  octree that is done when it covers so much of the box of the source that a
  quarter of 2³² points could lie in it, and else when its units are listed,
  before it is read (EN-14, OQ-179). Counters of streamed points are 64-bit and
  have no such limit.

### 4.3 Coordinates

- **DM-13.** `X`, `Y`, `Z` are stored as `i32` with one scale and one offset
  per axis for the whole chunk. The coordinate is `offset + scale × stored`.
- **DM-14.** The scale and offset of a chunk are those of its first source, or
  of chunk 0 in a run that writes a merged file (DM-9, D195). Points of a source
  with another scale or offset are converted when decoded:
  `stored' = round((offset + scale × stored − offset') / scale')`,
  halves away from zero. The conversion is exact when the scales are equal and
  the offsets differ by a multiple of the scale: the stored integer then moves
  by that multiple. The offsets are decimals that `f64` rounds (an offset of
  0.03 is 2.9999999999999996 steps of 0.01), by more steps the larger they are,
  so the difference counts as a multiple when it is within `4ε(|offset| +
  |offset'|) / scale` steps of one, ε being 2⁻⁵², twice what the rounding of
  the offsets, the scale and the quotient can add up to; at least 10⁻⁶ and at
  most 10⁻² of a step (0.00002 for offsets of 9,400,000 and a scale of 0.001).
  Otherwise it produces one warning per source. A value that does not fit in
  `i32` is an error that names the source, the axis, and the coordinate as the
  source gives it. It is found before a point is read, in every run, where the
  headers leave no doubt: a source of which a chunk, or the merged file, reads
  every point, and whose declared box lies wholly outside what the scale and
  offset can hold. The whole run is refused then, also with `--keep-going`
  (EN-10). A box that the scale and offset of its own source cannot hold
  says nothing, and with `head` or a flag that goes by the record number a point
  may be dropped before it is converted: then the points decide. That error names
  the source that gives the scale too, and says to name one of a coarser scale
  first, or to write one file per source, or to run the sources apart when no
  file is written. The converted coordinates are those that stages read and
  outputs hold. Which chunk a point belongs to, and which cell of a raster, is
  decided on the coordinate of the source instead (DM-16, D136): the sources of
  two chunks may differ, and with them the numbers a point is rounded to.
- **DM-15.** Writing a cloud whose coordinates were neither changed nor
  converted MUST reproduce the stored integers of the input exactly.
- **DM-16.** Conditions, cell indexes and ownership tests are defined on the
  `f64` value `offset + scale × stored`. For a condition the numbers are those
  of the chunk (DM-14). For X and Y in the tests of DM-20 to DM-24 and in the
  cells of DM-29 they are those the source gives, its own offset, scale and
  stored integer, before any conversion, also an exact one: they are the same
  whatever chunk reads the point (D136). The source of an EPT dataset is the
  dataset: its numbers are those of IO-38, not those of a tile that has its own
  (IO-40). A condition on X or Y, or on Z near a
  step, can therefore pass a point in one chunk and not in another whose scale
  differs. An implementation may work on the
  stored integers only where it gives the same result for every input. For
  raster cells it does so wherever the grid qualifies: X and Y have the same
  scale `s > 0`; the resolution is `k = round(res / s)` units, `k` from 1 to
  500,000; each edge, rounded to the nearest whole number of units from the
  offset, fits in `i32`, and the edges are `ncols × k` and `nrows × k` units
  apart; and a bound of the error of lasR's quotient, computed from the
  distance of the resolution to `fl(k × s)`, the distance of each edge to
  the coordinate of its number of units, the size of the coordinates and
  their distance to the offset, and the number of cells, is at most 5e-7,
  half lasR's snap: the edges then lie on whole numbers of units within
  that bound. Points
  on and beyond the outer edges of the grid are converted. The conditions
  and their proof are in `crates/lasr-core/src/grid/integer.rs`. Phase 0
  established them (`docs/benchmarks.md`) with two more tests, of the
  resolution within one ulp of `fl(k × s)` and of each edge within 4 ulps of
  its coordinate, which the bound makes unnecessary and which refused grids
  whose offset is far from the data although they qualify. On other grids
  each point is converted.

Rationale: 12 bytes per point instead of 24, and a lossless round trip. Phase 0
measures the cost of the conversion in the algorithms (D9).

### 4.4 Chunks: order, names and ownership

The chunks of a run are made in one of three ways, as in lasR
(`FileCollection.cpp`). Chunk indexes start at 0.

- **DM-17.** By file (default). One chunk per source, in catalog order
  (IO-43). The name is the file stem without `.copc`; for an EPT source it is
  `ept`. A source flagged `noprocess` makes no chunk and serves only as a
  buffer for others; the other chunks keep the index of their source, as in
  lasR (OQ-142).
- **DM-18.** By grid (`chunk` option greater than 0). The bounding box of the
  catalog is cut into squares of the given size, aligned as in DM-28. Squares
  are numbered row by row from the north-west corner; a square that
  intersects no source is left out and the others keep consecutive indexes. It
  intersects a source when the two boxes, the square's and the declared one,
  touch, edges included, as in lasR: a file whose edge lies on that of a square
  can have points that the square owns (DM-21, `summarise_l_shape_chunks`).
  For some sizes that are not whole numbers lasR rounds the edges of the squares
  and has other chunks along the lines (V201).
  Each square is clipped to the catalog box. The name is the stem of the file
  that contains the centre of the square, or lies within 10⁻⁸ of it as in lasR,
  or else of the first file that intersects the square grown by the buffer,
  followed by `_<index>`. `noprocess` is ignored, as in lasR. A `chunk` that
  makes more than 1,000,000 chunks is an error (EN-42, OQ-141).
- **DM-19.** By query (reader with circles or rectangles). One chunk per
  query, in the order given, circles first when both kinds are present. A
  query meets a source when the bounding box of the query grown by the buffer
  of the run (EN-15) meets the box of the source, as in lasR
  (`FileCollection::get_chunk_with_query`); that of a disc is taken larger by
  the rounding of its edges, so that it holds every point that DM-22 accepts. A
  query that meets no source keeps its index, makes no chunk, and produces a
  warning that names it. The
  core region of a rectangle is the rectangle intersected with the catalog
  box. The core region of a circle is its disc, with its centre and radius,
  also when the circle crosses the catalog box, as in lasR since v0.23
  (lasR issue 147, `FileCollection::get_chunk_with_query`; `reader_circles`,
  `write_las_circle_edge`); when the four corners of the box of the circle
  intersected with the catalog box lie strictly inside the circle, the core
  region is that box, a rectangle, as in lasR (`reader_circles_covering`;
  D23). A query that meets a source only through the buffer
  makes a chunk that holds buffer points only, but for points outside the box
  that their source declares, which it owns when they lie in the query (DM-24):
  its core region is empty when the box of the query lies outside the catalog
  box, and holds no source when it lies in a gap between sources; its area still
  counts in `summarise` (ST-3). Names follow the rule of DM-18, and `noprocess`
  is ignored. Combining `chunk` with queries is an error, as in lasR.

Ownership decides which chunk a point is a core point of.

- **DM-20.** By file: a point is a core point of the chunk of its own source,
  whatever its position. Every point read from another source is flagged
  `buffered` (section 12, V13).
- **DM-21.** By grid, and for the cells of an automatic split (EN-12): a point
  belongs to the cell `[xmin, xmax) × (ymin, ymax]`, so that a point on a
  shared vertical edge belongs to the eastern cell and a point on a shared
  horizontal edge to the southern one, as raster cells do (DM-29). A cell on
  an outer edge of the region that was cut also owns the points on and beyond
  that edge. For the cells of an automatic split, ownership is first decided
  as for the chunk that was split (DM-20 for a by-file chunk, DM-22 for a
  rectangle query); the half-open rule then assigns each of those points to
  one cell, and a cell on an outer edge of the split region takes those of
  them on and beyond that edge. No other point is a core point of a cell.
  Ownership is tested for every point (V1). The edge that two chunks share is
  one `f64`, computed once for both, from the grid or from the cell that was
  cut, never from the box of each.
- **DM-22.** By query: a point is a core point when it lies in the closed
  query shape: the disc of a circle, the rectangle of a rectangle, each query
  tested against its own shape. lasR tests a rectangle that follows a circle
  in the same reader as the circle inscribed in it (V45).
- **DM-23.** A decoded point that is neither a core point nor inside the core
  region grown by the buffer is dropped. The grown region is closed; for a
  circle it is the circle with the radius grown by the buffer. With a buffer of
  0 the grown region is the closed core region, so a point on its edge that
  another chunk owns (DM-21) is kept as a buffer point; a per-chunk raster then
  counts it, as lasR does (DM-33, `rasterize_tags`). A point that is kept and
  is not a core point is flagged `buffered`. The engine does this in one place,
  for every kind of source (V2).

  Core, buffered or dropped, and every edge of DM-20 to DM-23, are decided on
  the coordinate that the source gives (DM-16, D136), before DM-14 converts it.
  With an edge at x = 1, a point at 0.96 is rounded to 1.00 by a chunk in steps
  of 0.25 and stays at 0.96 in one of steps of 0.01: tested once converted, it
  would have two owners when the eastern chunk is the coarse one, and none when
  the western is. What follows:
  - a core point can lie beyond the edge of its chunk once converted, by at
    most half a step of the chunk's scale. `write_las` writes it there, in the
    file of its owner, whose header box holds it; in a merged file of another
    scale (IO-27) it is rounded once more, by up to half a step of the file's.
    `summarise` counts it there, and gives its converted coordinate in a metric
    of X or Y; a condition on X or Y sees the converted one. A raster puts it
    in the cell of the source's coordinate (DM-29);
  - a point is in a query (DM-22), rectangle or disc, by the source's
    coordinate, and is written with the converted one, which can lie outside;
  - the points kept, and so those `head n` counts (FX-16), are those of the
    region in the source's coordinates.

  The units read for a chunk, whatever says where their points are (the cube
  of a node or a tile, the cells of a LAX index, the declared box of a file),
  must include every unit that can hold a core or a buffer point of it. The
  region is that of the core and the buffer, but without end on each side where
  the chunk is on an outer edge of what was cut, since such a chunk owns the
  points beyond (DM-21): of a COPC file with a stale header, read by grid, the
  nodes of the closed core regions gave an owner to 1,716 points of 4,001, and
  regions without end to all (review of D136). A reader that also takes the
  units whose points could enter the region by being converted (IO-34, IO-48)
  reads more than this needs, and loses nothing.
- **DM-24.** A point of a source that lies outside the declared bounds of that
  source (a stale header, or EPT bounds tighter than the data) is kept and owned
  as DM-20 and DM-21 say. The run report counts such points per source. Chunks
  are planned from declared boxes, so two things can still go wrong with one
  (`summarise_strays_chunks`). By grid, it can have no owner: when it lies in a
  square that no declared box touches, which is left out (DM-18), or in one that
  is a chunk but does not read its file, whose declared box does not touch the
  chunk's region. DM-23 asks for the units of such a file, and only its data
  would say so. By query, a point in the shape of a query has no owner either
  when the box of its file does not touch that of the query grown by the buffer;
  one in no query, or of a source flagged `noprocess`, was not asked for and
  does not count (OQ-145). And in a merged raster of metrics that do not stream,
  its cell can be one that no chunk writes (DM-30, D144). The report counts the
  points outside their box, by more than half a stored step, and those of them
  without an owner, each point once: the points of a read unit are counted when
  the run first decodes it. In a file with an index, of which chunks read other
  parts, each record is counted once. A unit that no chunk reads is not counted.
- **DM-25.** With a buffer of 0, a by-file chunk reads no other source. lasR
  reads every source whose box meets the box of the chunk, even with a buffer
  of 0, and counts their points inside that box (V13,
  `summarise_overlapping_files`). By-grid chunks differ: at a buffer of 0
  they keep the points on their edges that a neighbour owns (DM-23), and a
  per-chunk raster counts them (DM-33).

### 4.5 Rasters

- **DM-26.** A raster is a north-up grid of square cells with one or more
  `f32` bands. A band has a name. The no-data value is −9999.
- **DM-27.** A raster output of a run is defined on one grid, whatever the
  chunks. For a merged output the grid covers: the aligned bounding box of
  the catalog; or, when the reader has queries, the aligned union of the
  boxes of the core regions (DM-19) of the queries whose box meets the
  catalog box: a rectangle clipped to the catalog box, the box of the whole
  circle for a circle that crosses it (`rasterize_circle_edge`: 11 columns
  west of the file; until v0.23 lasR clipped every query box; D23); or the
  aligned catalog box when no query meets it. This is lasR's
  rule (`parser.cpp`).
- **DM-28.** Grid alignment follows lasR (`Grid.cpp`, `ROUNDANY` in
  `macros.h`), each operation rounded in its order: lasR's results are those
  of its amd64 build, whose operations are not fused, which the reference
  image pins (`tests/golden/grid`, made by lasR's own `Grid`). For a box and
  a resolution `r`, with `round` rounding halves away from zero:

```text
xmin' = round((xmin − r/2) / r) × r
xmax' = round((xmax − r/2) / r) × r + r
ymin' = round((ymin − r/2) / r) × r
ymax' = round((ymax − r/2) / r) × r + r
```

  The grid has `round((xmax' − xmin') / r)` columns and
  `round((ymax' − ymin') / r)` rows, each at most 4,294,967,295. lasR also
  refuses a grid of more than 2,147,483,647 cells; lasr-rs does not (D28,
  V63). A box and a resolution whose aligned edges overflow, or whose
  coordinates are too large for `f64` to tell the edges of a cell apart
  (no column or no row), make no grid.

- **DM-29.** The cell of a point follows lasR (`Grid::cell_from_xy`): `col =
  snap((x − xmin') / r)` and `row = snap((ymax' − y) / r)`, rows counted from
  the north, where `snap(q)` is the nearest integer when `q` is less than 1e-6
  from it (lasR's `<`) and `floor(q)` otherwise. A point on a vertical cell
  line therefore falls in the cell east of it and a point on a horizontal line
  in the cell south of it. A point on the east or south outer edge of the
  raster falls in the last column or row. A point that the rounding of DM-28
  leaves outside the grid, by less than 1e-6 of a cell on any of the four sides,
  is on that edge: lasR loses it (V287, D268). With queries this holds only for
  a point that lies in the chunk's query (DM-22), the whole one when it was
  split. A buffer point on that line belongs to the cell beyond the raster, as
  in lasR (`rasterize_l_shape_query_edge`). For a merged raster the edges are
  those of the whole grid, never those of a chunk (V21). `x` and `y` are the
  coordinates of the source (DM-16, D136), so every chunk that reads a point
  puts it in the same cell. DM-30 says which chunk writes that cell. With
  converted ones a point near a cell line could be in one cell for a chunk and
  in the next for another, and be missing from a merged raster, or in it twice
  (V160). For a file written per chunk they are the edges of that file's window
  (DM-30), as in lasR: a point on the south or east edge of the window falls in
  its last row or column (`rasterize_tags`, `rasterize_per_chunk`; proposed,
  OQ-22).
- **DM-30.** The raster window of a chunk is the aligned core region grown by
  `ceil(buffer / r)` cells on each side. It is what later stages that connect to
  the raster see (EN-32), with the points of the buffer in its cells also where
  the metric streams, no cell blanked by a circle, and with queries also beyond
  the raster of the run, where there are points too. There a point is in the
  cell that a run without queries puts it in: the last line of a query is no
  edge of the window, only that of the aligned catalog is. Its outermost cells
  may lack points that the chunk did not read: the window says which cells are
  *complete*, those in which no point of the catalog can count that the chunk
  did not keep (DM-23), by where the boxes of the files let points be (OQ-342).
  The test is made for each cell: for a circle against the disc grown by the
  buffer, and for chunks that read their file alone against the boxes of the
  others. In a file written per chunk, only the cells of the aligned core region
  are written. In a merged raster a chunk writes:
  - for the metrics that stream (FX-13), every cell that one of its core points
    falls in (EN-27), but for the cells that the mask of a circle blanks
    (DM-31);
  - for the others, the cells of the aligned core region and those that DM-29
    gives to the points of the closed box of the core region. The second adds
    cells where an edge lies on a cell line: at positive coordinates the row
    south of a south edge, at negative ones the column east of an east edge,
    since DM-28 rounds halves away from zero and DM-29 puts a point on a line
    south or east of it. lasR loses such a point where no neighbour writes
    the cell (V21, `rasterize_l_shape`, `rasterize_l_shape_negative`). For a
    circle, it is the aligned region alone, masked;
  - with a window larger than `res`, also the cells that the window of a point
    anywhere in the closed box `[xmin, xmax] × [ymin, ymax]` of the core region
    can reach (D142). By FX-15 they are the columns from
    `floor((xmin − h − xmin') / r)` to `floor((xmax + h − xmin') / r)` and the
    rows from `floor((ymax' − ymax − h) / r)` to
    `floor((ymax' − ymin + h) / r)`, clipped to the grid. Without them, the
    cells between and around the boxes of the files that hold no point, and
    that only a window reaches, would depend on how the run is cut (V162).

  The last does not apply to queries: a rectangle or a circle writes the cells
  of its own region, and the chunks that an automatic split makes of a
  rectangle (EN-12) write only the cells that the whole rectangle would, so
  that the raster does not tell whether the engine split it
  (`rasterize_l_shape_window_queries`). Nor does it apply with
  `independent_files`, where a chunk reads no neighbour and would put a partial
  value over the one of the file that holds the points. The cells of its closed
  box it does write, since many are written by no other chunk, and DM-32 ranks
  them.
- **DM-31.** For a circular query whose chunk buffer is at least one cell, the
  written cells are masked as lasR masks a whole circle (`Raster::write`):
  with `nc` and `nr` the columns and rows of the window the whole circle would
  have, without its buffer cells and without the catalog box (DM-28 applied
  to the box of the circle), and `(col, row)` the indexes of a cell in that
  window, a cell becomes no-data when, in single precision,
  `sqrt((col − nc/2)² + (row − nr/2)²) > nc/2`. For a whole circle this is
  lasR's mask. A circle that crosses the catalog box is masked as a whole
  circle too, its box lying in the grid of DM-27, as in lasR since v0.23
  (`rasterize_circle_edge`; until then lasR masked it with the smaller circle
  of V16, and 84 cells differed); a circle whose core region is its clipped
  box (DM-19) is a rectangle and is not masked (`rasterize_circle_covering`,
  where the mask of the whole circle would blank one corner cell; D23).
  With a buffer of 0 nothing is masked. The mask holds for every metric, also
  one that streams, as in lasR: a circle of 15 m on `Megaplot.las` with a
  buffer of 10 m gives 657 cells for `count` and for `z_mean`.
- **DM-32.** Cells of a merged raster that several chunks write (DM-30):
  - for the metrics that stream (FX-13), each chunk contributes its core
    points only and the cell takes the maximum of the maxima, the minimum of
    the minima, or the sum of the counts. No buffer is needed. Counts are
    summed as whole numbers, up to 4,294,967,295, and rounded to `f32` when the
    raster is written;
  - for the other metrics each chunk computes the cell from all the points it
    read, core and buffer, with the buffer of FX-15, which reaches every point
    of every cell a chunk writes. The chunks then agree on the points of a cell
    (DM-29) and, but for the conversions named below, on its value. A value
    wins over no-data, and between two values the chunk that is earlier in
    the order wins. With `independent_files` the chunks do not agree: a value
    from a chunk's aligned core region wins over one from the cells of its
    closed box
    (DM-30), which can hold a few points of its edge only; then the earlier one
    wins.

  The result does not depend on the order of execution (V8). For chunks made by
  file, by grid or by an automatic split, of sources whose points lie in their
  declared boxes, a run in several chunks gives the raster of a run in one
  chunk, but for this:
  - the values that a chunk converts to its first source: Z, rounded by up to
    half a step (DM-14), other built-in attributes stored in another type, and
    attributes dropped (DM-9), and the points that a condition near such a step
    passes or not (DM-16). It holds for every metric, `z_min` and `z_max` among
    them;
  - what works by chunk: `head n` keeps points of each (FX-16), a chunk of a
    `noprocess` source writes nothing (DM-17), and with `independent_files`,
    for metrics that do not stream, cells near an edge miss the points of the
    neighbour (EN-15), and the cells of D142 stay empty.

  Points outside the declared box are the matter of DM-24. Chunks of queries
  are not parts of one: where rectangles touch or overlap, a point that two of
  them own counts twice in a `count` that streams, and once in the value of a
  metric that does not, which is one chunk's; circles that overlap can disagree
  at their rims (D143).
- **DM-33.** A raster written as one file per chunk is the window of DM-30,
  computed from all the points the chunk read, core and buffer (DM-23), with
  the cells of DM-29 on that window. With a buffer of 0, a by-grid chunk
  still keeps the points on its edges that a neighbour owns, so a point on a
  shared chunk edge counts in the files of both chunks, as in lasR
  (`rasterize_tags`); a by-file chunk reads no other source (DM-25), so its
  file holds its own points only (lasR also counts the points of files that
  overlap, V13). The mosaic of the files then differs from the merged raster
  on the rows and columns of chunk edges (proposed, OQ-22).

  Two more things are as in lasR. With a buffer, a point on a south edge that
  lies on a cell line, or at negative coordinates on such an east edge, falls in
  a cell of the buffer, which is not written, and can be in no file: the first
  cell of the last row of `nw.las` of the L-shape counts 5 points with a `count`
  alone, whose buffer is 0, and 4 when `z_mean` is asked for beside it (run in
  the reference image). And with a window, the cells that two files share can
  differ at resolutions that are not exact in `f64`, such as 0.1 to 0.3: each
  file has its own origin, FX-15 has no `snap`, and a side of a window on a cell
  line is computed to lie on one side of it in one file and on the other in the
  next. In the model of the review, cells that two files share differed in 43
  of 395 runs, and never at a resolution of 0.5, 1, 2, 4 or 5.

### 4.6 Vectors

- **DM-34.** A vector output is a list of features. A feature has a geometry
  (point, line string, polygon or multipolygon, with or without Z) and named
  attributes of type integer, real or text.

### 4.7 CRS metadata

Version 1 carries the CRS and never transforms coordinates (D4).

- **DM-35.** The CRS of a LAS source is read from its WKT record (user
  `LASF_Projection`, record 2112), else from its GeoTIFF key records. When
  a file holds several WKT records, the WKT record is the first, the
  variable-length records before the extended ones and each kind in file
  order, that holds more than whitespace before its first NUL; it is taken
  up to that NUL as lasR takes it (`strnlen`, `crs_wkt_bytes_after_nul`)
  and kept even when it cannot be parsed. A record's user ID is compared up
  to its first NUL, as LASlib compares it (`strcmp`). A WKT record that holds
  nothing but whitespace before its first NUL thus gives way to the next
  one, then to the key records (D30; lasR takes it for the CRS, which then
  has neither code nor WKT, V64), and a WKT in an extended record comes
  before the key records (D32; lasR reads it only when the keys and the
  WKT of an ordinary record give no valid CRS, V66). When a file holds several
  key directories (record 34735), the first is read, as in PDAL, in the order of
  the WKT records, with the first record of doubles (34736) and the first of
  text (34737); lasR reads the last (D155, V165). When these keys are the CRS of
  the file, a warning says when a later directory disagrees (IO-24): when it
  does not have the same keys with the same values. A value in the doubles, in
  the text or after the entries of the directory itself is what stands there,
  wherever that is, a citation included; the second directory goes with the
  second record of doubles and of text, and so on, or with the last when there
  are fewer. The order of the keys, the revision and an entry that repeats a key
  say nothing, nor does a later directory without a key or that cannot be read;
  what was left in the file (IO-33) is not known to disagree. The CRS of an EPT
  source is, as in lasR: `srs.wkt`; else
  the code of `srs`, when the EPSG table gives it a WKT (DM-40; lasR has GDAL
  make one); else the CRS of the probe tile (IO-38); else the codes of `srs`. A
  missing or empty `srs` is accepted. V32 records that lasR's order was once a
  deviation. Whatever was read is kept unchanged. A source of a VPC has the CRS
  the VPC declares (IO-46), as in lasR (`summarise_bcts_vpc`).
- **DM-36.** The CRS module extracts, without a CRS database:
  - from a WKT string, WKT 1 or WKT 2: the EPSG code of the root object when
    it carries one; the kind of the root object: projected, geographic,
    geocentric, vertical, compound or other (a WKT 2 `GEODCRS` is geographic
    or geocentric by its coordinate system, ellipsoidal or Cartesian; CL-4
    and IO-26 need a vertical CRS alone and a geocentric one told apart);
    the codes of the horizontal and vertical parts of a compound CRS, its
    first part that is not vertical being the horizontal one, and the kind
    of its horizontal part; the linear unit of the horizontal part, its
    name as written and its factor to metres, which `lasr info --json`
    reports (CL-4); a geographic CRS has none; and the unit of
    the heights, where the CRS says it: that in the WKT of the vertical part
    or of a third axis, in the GeoTIFF key 4099, or else that of the code of
    the vertical part, of which 15 of those that GDAL knows are not in metres
    (PROJ 9.4). A `BOUNDCRS` takes the code
    and the kind of its source CRS. The string is read as GDAL 3.8.4 reads
    it, since lasR reads every WKT through GDAL: whatever follows the first
    complete root is ignored, but for ESRI's form of a compound CRS, a
    `PROJCS` or `GEOGCS` root, a comma and a `VERTCS` root (in any case,
    whitespace allowed around the comma), which is a compound CRS of the two;
    a `VERT_CS`, a `VERTCRS` or any other second root, or a first root of
    another keyword, leaves the first root alone, and a compound root of
    fewer than two parts is refused (`las14_pdrf6.laz`). Only a code whose
    authority is EPSG is a code (D27; lasR reports the code of any
    authority, V62); a code is a whole number from 1 and a unit factor a
    finite number above 0, else there is none. When the root of a compound
    CRS carries a code that the EPSG table has, the WKT has a horizontal and
    a vertical part, no part carries a code of any authority, and the
    horizontal part is of the kind of the horizontal part of the table's WKT
    of that code, the two parts take the codes of the parts of that WKT
    (D29); otherwise no part code is taken. A string that cannot be parsed
    is kept (DM-35) with nothing extracted, and so is one of more than
    100,000 bytes, which is not parsed (D75, the limit of GDAL and so of
    lasR), with a warning that names the source; the codes that GeoTIFF keys
    beside it hold are not read either (V110);
  - from GeoTIFF keys, the code of the CRS by the first of these rows that
    applies, a code being a value from 1 to 32766: key 3072 holds a code:
    that code, whatever key 1024 says; key 3072 holds another value than 0
    (32767, user-defined, or a private value from 32768), or key 1024 is 1
    (projected): a projected CRS of user-defined keys, without code,
    whatever key 2048 holds (a user-defined projection on an EPSG
    geographic base, `crs_geotiff_custom_projection`); key 2048 holds a
    code: that code; else no code, and the kind key 1024 gives when it is 2
    (geographic) or 3 (geocentric). The kind, the parts and the linear unit
    of a code that the EPSG table has are the table's, as for a CRS known by
    codes, so that the kind agrees with the WKT the CRS gives: a compound
    code gives the codes of its parts, and 4978 in key 2048 is geocentric.
    When the table lacks the code, the CRS is projected in the first row,
    and in the third geocentric when key 1024 is 3, else geographic. Key
    4096 gives the vertical code, which makes the CRS compound. A CRS made
    of user-defined keys is one whose horizontal part has no code by these
    rows; it yields no code, where lasR reports key 3072, 32767 (V41). The
    linear unit of a projected CRS that the table does not describe is that
    of key 3076 when it holds 9001 (metre), 9002 (foot) or 9003 (US survey
    foot).

  A CRS known only by codes takes its WKT and its kind from the EPSG table
  (DM-40).
- **DM-37.** `set_crs` replaces the CRS of the pipeline from that stage on,
  with an EPSG code or a WKT string, as in lasR. A code must be in the EPSG
  table (DM-40): any other code, a vertical one included, is an error at plan
  time that names it and asks for `set_crs` with a WKT, as lasR fails on a
  code that GDAL cannot import (lasR accepts every code of PROJ's database,
  V58). With both a code and a WKT, the WKT is the CRS and is written as
  given; the code of the CRS, which ST-3 reports and IO-56 writes, is the
  given code, and a warning is printed when the root of the WKT carries
  another code, or carries none and is a CRS of another kind than that of the
  code. lasR uses the code and ignores the WKT (V57). A WKT that cannot be
  parsed, or is longer than is parsed (D75), is an error at plan time too, as
  lasR fails on one that GDAL cannot import. A code beside a WKT need not be in
  the table: it is the one reported, with the same warning when the root of the
  WKT carries another (D209).
- **DM-38.** A writer that needs a WKT string (a LAS file of format 6 or more,
  a COPC file) when none is known MUST fail before reading with a message
  that says so and asks for `set_crs` with WKT. No WKT is known for a CRS
  made of user-defined GeoTIFF keys (DM-36, a projection of user-defined
  keys on an EPSG geographic base among them), for a code that the EPSG
  table lacks,
  and for a horizontal and a vertical code (GeoTIFF keys 3072 or 2048 with
  4096, EPT `srs` with both); a single code of the table gives its WKT
  (DM-40).
- **DM-39.** Sources of one catalog with different CRS produce a warning, as
  in lasR, and the CRS of the first source is used. Two CRS read as WKT are
  the same when their texts are; two CRS known by GeoTIFF keys or codes when
  their codes, kind and unit (DM-36) are, or, for user-defined keys, when the
  contents of the key records are; a WKT and keys never are, even of one
  code, as in lasR, which compares the code and the text of the WKT (the unit
  of the heights does not count; ST-19 looks at it for itself); and a
  source without CRS differs from one that has one. The warning is one for
  the catalog: it names the first source, the first that differs, and counts
  those that differ. A CRS that a VPC does not declare is compared once its
  file was opened (IO-47). When it does not declare that of the first source, and
  a stage uses it or has a need in metres to convert (ST-10), the header of that
  file is read before the first point, whether or not a chunk reads the file, for
  `info` also in a run without points; one that cannot be read is an error
  (D293).
- **DM-40.** The CRS module embeds a table of EPSG codes and their WKT, the
  `crs-definitions` crate (D19): 6,184 codes from 2000 to 32766. A code with
  a non-empty entry in the table gives its WKT and its kind, the root of
  that WKT: projected (`PROJCS`), geographic (`GEOGCS`, `GEOGCRS`, or a
  `BOUNDCRS` whose source is one), compound (`COMPD_CS`, whose parts give
  the codes of DM-36) or other (`GEOCCS`). Of the 6,176 non-empty entries,
  4,963 are projected, 740 geographic (545 `GEOGCS`, 79 `GEOGCRS` and 116
  `BOUNDCRS`, all of a `GEOGCRS`), 277 compound, each with the codes of both
  its parts, and 196 geocentric. Any other code, vertical codes included,
  is absent. The WKT is written as the table holds it: WKT 1 for
  5,981 codes and WKT 2 for 195 (79 `GEOGCRS`, 116 `BOUNDCRS`), although
  LAS 1.4 R15 defines the WKT of its records as the OGC text of 2001,
  WKT 1; lasR writes the WKT 2 that GDAL makes for every code. The table
  gives a WKT and a kind, never the code of a CRS known by a code: that is
  the code itself (ST-3). The WKT of 32 entries carries another code, which
  a file written with it reads back with (DM-36): 7 roots (4327, 4329,
  4381, 4383, 6979, 6986 and 8449; the WKT of 4327 has the root code 4329)
  and the source CRS of 25 of the 116 `BOUNDCRS` (4339 → 4931). The table
  serves `set_crs` by code (DM-37), the WKT of a CRS known by one code, from
  GeoTIFF keys or EPT `srs` (ST-3, IO-26, DM-38), and the kind of a code
  written as GeoTIFF keys (IO-26, IO-56). A CRS known by a
  horizontal and a vertical code has no WKT: the table has no vertical CRS,
  and no compound code is looked for. The table gives text only: no
  coordinate is ever transformed (D4).

## 5. Input and output

### 5.1 Byte sources and URLs

- **IO-1.** All readers work on a byte source: an object that answers "read this
  range". Its length is learned from the first ranged answer (`Content-Range`),
  never from a separate request. A later answer that gives another length is a
  final error: the object changed while it was read. So is an answer to a range
  that gives no length, and fewer bytes than the range has within the length
  that is known. A whole object whose answer gives no length is held against the
  known one too: more bytes are the same error, and fewer a connection that
  ended early, which IO-9 retries (IO-15). So once the length of an object is
  known, no read comes back short in silence. An answer whose end only the end
  of the connection marks gives no length (IO-15). The length of a local file is
  the one it has when it is opened first; one that was written to, cut or added
  to since is a final error too at its next read, and so is one that is another
  file when it is opened again (IO-5). Local files, HTTP objects and S3 objects
  are byte sources. Readers never assume a file system.

  A remote object that another of the same length takes the place of is told by
  its `ETag` and its `Last-Modified` (D219). The first answer that begins at
  the first byte of the object, for a LAS, LAZ or COPC file that of its header,
  fixes both, and with them the first 64 KiB of the object, or all of a shorter
  one. The catalog keeps them, as hashes, for the reader of the points, also of
  a header that it does not keep (IO-33). An answer differs when it has one of
  the two that the first had too, and it is another, unless both have the same
  strong tag, which promises the same bytes whatever the date is. Then the first
  bytes are read again, with requests that count as metadata (IO-13). When they
  are others, it is the final error that the object changed, which ends the run
  (IO-17). When they are the same, and came with the tag and the date of the
  answer, the read goes on: servers behind a balancer give different tags for
  one file. An answer that does not differ costs nothing, nor does one that
  brings the first bytes itself. What follows from this rule:
  - Every answer for the object is looked at, not only the first for its
    points, so that a file that is replaced between two of them is found at the
    next one that says so. The points decoded before are not given back: the run
    ends.
  - First bytes that come with another tag than the answer has say nothing of
    it: another server behind the balancer sent them, which may have an older
    file. They are read again until they come with the tag of the answer or are
    others. After eight readings that brought only what was known, the attempt
    has failed for the moment, and the range itself is asked for again after the
    wait of IO-9: the next answer often has a tag that is known, and servers
    that were out of step may agree again. Only after the last attempt is it an
    error, of the run, that the servers give different versions of the object.
    It is not remembered for the open file. Servers with the same file and a tag
    each did not come to that, whether one of them answers one request in 100 or
    each has connections of its own.
  - The first bytes are asked for again with `Cache-Control: no-cache`, which has
    a cache on the way ask its server, and which no other request has. On S3 the
    header is not signed. Before a cache that gives what it kept all the same, a
    sound file whose tag changed can end the run.
  - First bytes that come without a tag and a date that the answer has too say
    nothing of it either. When all eight came so, the answer is taken for one of
    the object, since the server does not tell, with the warning below. What came
    so is not remembered, and the next tag is looked at like the first.
  - A tag that came with the same bytes is not asked about again, and answers
    that come together have the bytes read once. After eight tags for one open
    file that came with the same first bytes when they were read again, its tags
    are taken to mean nothing, and so with eight dates, each apart: a server
    that names each answer otherwise would cost two requests for one (OQ-183).
    Of a date that follows the clock beside a tag that stays only the date is
    let go. Where both are, a file that is replaced is found by its length alone.
  - When both the tag and the date have changed, and the first bytes and the
    length have not, the file may have been written again, and points of both
    versions may be in the result: one warning says so for the file, however
    often it is opened. So it does when nothing said of which version the first
    bytes were. It comes also for servers behind a balancer that have
    copies of one file with dates of their own. A tag that changes alone, or a
    date alone, gives none.
  - A weak tag (`W/"a"`) has the text of the strong one, as HTTP compares them
    for a GET, but promises the same content and not the same bytes: a server
    that keeps one over a change of the bytes hides it, unless `Last-Modified`
    tells.
  - Of a server that sends neither, only the length is known, as before. A date
    counts whole seconds: without a tag, a file that is replaced within the
    second of its last change is not found.
  - What is compared is the first 64 KiB: a file with the same first bytes and
    other points behind them goes on, with the warning when both have changed
    (OQ-184).
  - The bytes are read again within the attempt that met the other tag, in its
    place under the limit of IO-6, so that nothing waits for a place that it
    holds itself. A failure that may pass has the attempt made again (IO-9). Any
    other ends the run, a 404 too: the object was there a moment before, and no
    unit is missing for it.
  - It is the same for S3, which sends both with every object, and for plain
    HTTP; after a redirect, the answer that counts is the last one.
- **IO-2.** Accepted locations: a local path; `http://` and `https://` URLs;
  `s3://bucket/key`. For compatibility with lasR pipelines, the prefixes
  `/vsicurl/` and `/vsis3/` are accepted and mapped to the two forms above.
  Other `/vsi…/` prefixes are an error that names the prefix, and so is a URL
  of another scheme (`gs://`, `ftp://`, `file://`) for its scheme. Spaces
  around a location are ignored. `http`, `https` or `s3` followed by `:` but
  not `://`, or by `//` without `:`, is an invalid location, not a local
  path, and its message shows the scheme alone; so is any other text that
  holds `://`, such as a URL in quotes or after a byte-order mark. A URL may
  carry user information (`user:password@host`), which is sent, as HTTP
  basic authentication, and never printed (IO-4): it is what precedes the
  last `@` before the host. An `@` after the host, in the path, the query
  string or the fragment, makes the location invalid; it is written `%40`
  there, and so a signed URL whose query string holds an `@`, as those of
  Google's version 2 signing do, is given with `%40`. This rule holds for
  the locations and proxy variables a user gives; the `Location` of a
  redirect, which a server sends, is read by RFC 3986 alone (IO-15). A host
  that holds a `%40` makes any URL invalid, a redirect's too: no host has such
  a name, and what stands there may be user information, whose `@` is written
  as it is. The bucket of an S3 location follows S3's rules for names: 3 to 63
  lower-case letters, digits, dots and hyphens, beginning and ending with a
  letter or a digit, which leaves no room for user information. An S3 location
  that a user gives takes no query string and no fragment: a `?` or a `#`
  makes it invalid, its message redacted and saying that a signed URL is an
  `https` URL, so that a key that holds `?` or `#` cannot be named (D156). In
  a VPC a `#` can (D153, IO-46), so that a name printed for a file of a VPC
  may not be one to type.
- **IO-3.** The query string of a URL is sent with every request for that URL
  and for the URLs derived from it (IO-41), which is how signed URLs work.
- **IO-4.** Query strings and credentials MUST NOT appear in errors, logs,
  progress or reports. A URL is printed without its query string and its user
  information. Since no `@` may follow the host of a URL a user gives (IO-2),
  what is printed of such a URL, its scheme, host, port and path, can never be
  part of a password that holds `/`, `?` or `#`; the target of a redirect, which
  a server sends, is printed as RFC 3986 reads it. A location that cannot be
  parsed is printed without any character that could be user information
  (everything up to its last `@`) or a query string (everything from its first
  `?` or `#`), and with its scheme only when that has the characters of one.
  Nothing is printed after the scheme, or after a `/vsicurl/` that no scheme
  follows, when a `%40` stands there after the last `@`, or without one: it
  may stand for the `@` that ends a password. Text before the scheme, a
  quotation mark or a byte-order mark for one, changes none of this, and is
  not printed itself when it holds a `:`, an `@` or a `%40`; nor is a scheme
  that follows such text and is not one of IO-2, since it may be the end of a
  password. No logger may enable the trace level of `ureq`, at which it prints
  the URLs it requests with their query string, and every byte it sends and
  receives, the signatures and the credentials of section 5.3 included. A local
  path that a user or a VPC gives and that is not there may be a URL that lost
  its scheme: it is printed as a location that cannot be parsed is, and the
  message says so when a part was left out. A file that is there is no URL, and
  is named whole when it cannot be opened (IO-44): one that the user may not
  read, that is not a regular file, or that a directory holds, a link to
  nothing among them. The `Debug` of a location, which does not know whether
  the file is there, prints every local path as that of a file that is not. A
  URL that is malformed twice over is not told from a name: without its scheme
  and with a query string that starts with `&` or `%3F`, or with a password
  and no `@`, it is printed. What stands for the port of a URL and is not a
  number is not printed. What is printed on purpose is a `%40` in a name,
  since files have such names (D107): in a local path or a relative name
  without an `@`, and in the path of a valid URL, so that
  `https://u:12/SECRET%40host/x.las`, a URL of the host `u` and the port 12,
  shows its path.
- **IO-5.** Local files are read with positional reads from the calling
  thread. They do not go through the I/O scheduler. What is no regular file is
  refused before it is opened: a named pipe would never answer.

  Any number of local files is in use at once, and at most 96 of them are open in
  the process (`MAX_OPEN_FILES`; OQ-188): a process may open 256 files on macOS
  and 1,024 on Linux, unless it is told otherwise. When another file is needed,
  the one read longest ago is closed, and opened again when it is read; reads
  between two openings are not told apart. So 96 files are read at the same
  moment, each by any number of threads. A read of one more waits until one of
  the 96 is no longer in use, and reads that come after it wait behind it.
  Whoever holds a descriptor, to open, read or close a file, holds no other and
  waits for none, so that the wait ends unless every one of the places hangs, 96
  or fewer, as on a network mount that went away.

  When the system refuses a descriptor, it gives fewer than 96: as many as it
  gave are the most from then on. An idle file is closed for the one that was
  refused, or a read in progress is waited for. Only when none of these files
  holds a descriptor any more is it an error, of the run (IO-17). The bound
  stays low, and is at least 1, also when descriptors become free: asked for
  again, they would be taken from the outputs and the connections, for which no
  idle file is closed. The run warns of a lower bound at its end, with the
  number. It is 96 again once no local file is held any more, open or closed,
  and so for the next run of a process.

  A local file must have the length and the time of modification that it had when
  it was opened first. The open file is asked for them after the bytes of every
  read, one call of the system more, so that a file that changed is noticed
  whether it stayed open or not: a file that was written to, cut or added to is
  an error of the run, which says that the file changed, at every read from then
  on (OQ-190). A file that is opened again must also be the same one: on Unix by
  its device and its number, elsewhere by its time of creation. One that is no
  longer there, or in whose place another is, is the same error. One that was
  deleted, or whose name another file took, while it stayed open is read to its
  end: its bytes are the right ones. A file given by a relative path is looked
  for by its absolute path, and by the relative one when that fails, as below a
  directory that was renamed. What is not noticed: a file written to with its
  length and its time as before, as within one tick of the clock of its disk, and
  on Windows another file with the same length and times.

### 5.2 I/O scheduler

One scheduler serves every remote request of a run. In lasR each reader owns
its downloads, so the number of connections is the product of the readers and
the per-reader prefetch depth (16 × 4 = 64 on the `parallel-ept-acquisition`
branch). In the phase 0 benchmark that branch downloaded 566 MB for 391 MB
of tiles, 487 of the 1,592 tiles having more than one request
(`docs/benchmarks.md`).

- **IO-6.** The number of requests in flight is limited globally, not per
  reader, and the limit adapts (D80, D81). It starts at 8 and stays between 1
  and a ceiling of 64. The run is cut into intervals of 1 s that follow each
  other from its start. The scheduler knows of each request in flight when it
  started, when the headers of the answer that gives the object came, not those
  of a redirect on the way nor of an error page, and how many bytes of the body
  came since then; of each interval, whether requests waited in it, at any
  moment, for a place under the limit. A request held back by the bytes that
  are not decoded yet (IO-14) does not wait for a place. A retry is a
  request of its own.

  A **share** is the rate that each request is to keep: twice the minimum rate
  of IO-8, 2 KiB/s. The rate of a body is that of its last 5 s, of an interval
  when the setting makes that longer, or of the time since its headers when
  that is shorter, and is known once it has flowed for an interval, 1 s. A
  request is a **proof** that the last raise did no harm when it started at the
  last raise that let requests start, or later (one that finds as many in
  flight as the new limit, after a fall, lets none start and asks for no new
  proof, D148), its headers came within half their timeout of IO-8, 15 s, its
  body received 1.1 shares or more, and it ended with its bytes or has flowed
  for 1 s; a body that ended before its rate is known received enough.

  The limit moves in four ways, and in no other. The first three happen at the
  end of an interval in which requests waited:
  - **Raised.** It becomes the sum of the requests in flight, each counted with
    the shares that its body receives, 1.5 at most, and with 1.5 when its rate
    is not known yet, as each place is that a request left as it ended; rounded
    up, and at most `ceil(1.5 × limit)` and the ceiling. So it grows by half
    when bodies receive 1.5 shares or more. It needs a proof among the requests
    that ended in the interval or are in flight at its end, and none is made
    when more than 1 in 20 of the requests that ended in the interval failed,
    when the bodies that receive less than 95 % of a share are a quarter of the
    limit or more, or less than 5 s after the limit was last held.
  - **Taken down.** When that sum is less than 95 % of the limit, it becomes the
    sum, rounded down, and at least 1: the link feeds no more. Each request
    counts 1 at most in it when anything but the 5 s stands against a raise.
    Without a minimum rate there is no share, every body counts in full, and
    nothing takes the limit down.
  - **Taken back.** When more than 1 in 20 of the requests that ended in the
    interval failed, though they did not halve the limit and it is not held, the
    last raise is undone, once, and the limit is held for 5 s.
  - **Halved.** A failure that IO-9 retries, whatever its kind (429, 503, 408,
    500, 502 and 504, the codes of S3 that IO-9 names, a timeout, a lost
    connection, one that cannot be opened, an empty answer in place of what is
    never empty, which a gateway in trouble sends), makes the limit
    `max(1, floor(limit / 2))` when more than 1 in 20 of the requests that ended
    in the last three intervals failed so; at most once in an interval, since
    the answers of requests sent together tell one state of the server. Each
    such failure, also one that comes after the halving of its interval, holds
    the limit: no raise for 5 s from then. A failure among many answers in those
    three intervals halves and holds nothing by itself, but it counts in its own
    interval, where it can stand against a raise or take the last one back. With
    fewer than 20 answers in the three intervals a single failure halves the
    limit. A missing object is an answer.

  An interval in which no request waited changes nothing: idle time and a
  demand smaller than the limit say nothing about the link. Bursts of reads
  take the limit to what they need. A limit that falls stops no request in
  flight; none starts until fewer than the limit are, and that more are in
  flight raises nothing. These numbers are settings (`SchedulerSettings`): the
  start, `initial_limit` (8); `ceiling` (64); `interval` (1 s; with 0 nothing
  is measured, the limit is never raised and every failure halves it); the
  raise, `growth_percent` (150); the share, `rate_margin_percent` (200, of the
  setting `min_body_rate`; 0: no share); the failures that pass,
  `failure_percent` (5, the 1 in 20 wherever it stands above); and the hold,
  `hold_after_halving` (5 s). These are constants of the rule: the 1.1 shares
  of a proof, the 95 %, the quarter, the 5 s over which a rate is taken, the
  half of the timeout, the three intervals, and that a halving is by half, once
  in an interval.

  A request that is withdrawn because nobody waits for it any more (IO-11) did
  not end: it counts neither as an answer nor as a failure. One in flight by
  then counts as any other when it ends.

  Each time something changes (a request queued or ended, an interval or a
  back-off over), every request that the limit lets start is started at once,
  in the order of need, which is the order in which the requests were queued.
  The end of an interval in which requests waited is an event of its own, also
  at the ceiling and when every place is taken, so that the limit follows a link
  that slows while no request ends.

  Where the rule is weak, as the owner was told (D81): a server whose headers
  take more than 15 s gives no proof, and the limit stays where it is; one that
  gives each request less than a share, however many there are, is taken for a
  link that is full; and where small reads share a slow link with large ones
  some bodies are cut and fetched again. A fourth case was found later, and
  comes with D148: beside a server that refuses above a few requests at once,
  large pieces draw more refusals, since the limit climbs back to the number
  still in flight before a request sent after the refusals was answered (60
  pieces of 8 MiB from a server that answers 503 above 8 requests: 110 s and 15
  refusals, against 89.5 s and 10 before D148; measured, OQ-100).

  Phase 0 measured one host and one dataset: the rate was proportional to the
  number of connections up to 32 and grew 1.69 times from 32 to 64, without a
  throttling answer; by arithmetic on the measured request time, not by
  measurement, a limit growing by one per step would have reached 32 only when
  the benchmark query was nearly fetched. P2b-4b confirms these defaults on a
  second host that the owner names (OQ-6), with the questions that D80 and D81
  leave to it.
- **IO-7.** Connections are kept open and reused. The pool of idle
  connections per host is at least as large as the ceiling of IO-6: it is
  the ceiling, per host and in all.
- **IO-8.** No request can block for ever (D33). Each attempt has these
  bounds, settings with these defaults: a name-resolution timeout (10 s;
  through a proxy, the proxy resolves the name of the host, and the proxy's
  own name counts against the connection timeout); a connection timeout
  (10 s for TCP, the TLS handshake and a proxy's tunnel together, shared
  among the addresses of the host); an idle timeout of 30 s on each read
  from and each write to the socket; the headers of the answer within 30 s
  of the end of the request; and, from the end of the headers, a minimum
  rate of 1 KiB/s over windows of 60 s that follow each other, counted on
  the bytes that arrive from the network, below TLS: body, chunk framing,
  trailers and TLS records alike. A window in which fewer than 60 KiB
  arrive, the body not being complete, ends the attempt with a timeout. The
  rate is checked after every read from the socket, which the idle timeout
  ends at least every 30 s, whatever HTTP or TLS does with the bytes read.
  Beyond its body an answer may send no more than 1 MiB (a setting) and a
  quarter of its body (IO-15), and the body of an answer that is not used is
  read only when its `Content-Length` announces at most 64 KiB, under the
  same bounds. An attempt whose body has B bytes therefore ends within 80 s
  before the body (10 + 10 s, then 30 s for the request, a GET of a few
  hundred bytes written at once, and 30 s for the headers), and within
  (1.25 B + 1.125 MiB) / (1 KiB/s) + 90 s for the body: at most 1.25 B +
  1 MiB are counted, and one read of 128 KiB more before the check that ends
  the attempt; every window that ended more than 30 s before the end brought
  60 KiB; and the last window is not complete. The bytes of the read that
  brought the end of the headers, up to 128 KiB, had arrived before the body
  started and take none of its time. That is 3 h 13 min for 8 MiB.
  Each redirect followed (IO-15) adds at most 80 s and 22 min for its page,
  and each retry (IO-9) as much as the attempt. An attempt whose answer may be of
  another object reads the first 64 KiB of the object again (IO-1). Each reading
  adds as much as an attempt for them. For one open file they are made one after
  the other, and an attempt waits for those of the answers before it: at most 16
  that brought a new tag or date, after which nothing more is asked, and for each
  attempt up to eight that brought nothing new; those that waited for them take
  what they found. They end when nobody waits for the answer any more. So 64
  reads of a file whose server names every answer otherwise, and takes 0.2 s for
  the first bytes, waited 1.6 s.
- **IO-9.** A failed request is retried up to 5 times with exponential back-off
  and jitter when the failure is transient: connection errors, timeouts, HTTP
  408, 429, 500, 502, 503, 504, and from S3 the codes `RequestTimeout`, which
  comes with 400, and `OperationAborted`, which comes with 409, whatever their
  status. So is an answer of status 200 with no byte to a read of a whole tile
  or hierarchy page of an EPT dataset, neither of which is ever empty (D176);
  any other object may be empty, and is taken as it comes. So is an answer of
  another version than the one that is known, when the first bytes of that one
  did not come (IO-1); it does not lower the limit of IO-6.
  Retry k, counted from 0, waits `0.2 s × 2^k × u`, with `u` drawn
  uniformly in [0.5, 1.5], and at most 20 s. Other failures are final. The
  transient connection errors are: a name that does not resolve, a connection
  refused or a host that cannot be reached, a connection reset or ended before
  the answer was complete, and a proxy that closes the connection without
  answering or answers 500, 502, 503 or 504 to `CONNECT`. Final failures include
  TLS and certificate errors, a proxy's 4xx to `CONNECT` (407 asking for
  credentials), an answer that breaks IO-15 and an object that changed
  (IO-1). The final error names the URL (IO-4), the byte range asked of the
  server, the attempts made and the last cause. A request that waits out its
  back-off holds no place under the limit of IO-6; once its wait is over it goes
  before the requests queued after it. A request that no reader waits for any
  more is not retried, and the wait of one of metadata for its retry ends when
  its last reader goes (IO-11). A credential endpoint that fails (IO-19) is not
  retried here: it had attempts of its own, and its error is kept for 30 s,
  longer than the five waits together, so that a retry would meet it again. Each
  read that needs the credentials ends with that error, and no request is sent.
  The retry count, the first wait and the longest are settings; with the
  defaults no wait passes 4.8 s (retry 4, `u` = 1.5), and the bound of 20 s
  concerns other settings.
- **IO-10.** Ranges of the same object are merged into one request when the
  gap between them is at most 64 KiB and the merged request is at most 8 MiB.
  The ranges a reader hands over at once are taken in the order of their
  start: a range joins the request before it when the gap and the size
  allow, ranges that overlap or repeat having no gap; a range longer than
  8 MiB is a request of its own. Ranges of metadata and of point data are
  not merged together, nor reads of whole objects, nor ranges of two opens
  of one URL, which are two objects. Each read gets its own bytes, cut from
  the answer, up to the end of the object. The gap and the size are
  settings.
- **IO-11.** Small metadata (headers, COPC hierarchy pages, `ept.json`, EPT
  hierarchy files) is cached in memory for the run. A reader says which reads
  are metadata; what they read is kept, so that a read of bytes inside what was
  kept makes no request, and a read of the same bytes as a request on its way
  waits for that request; a read of a whole object waits for one that takes as
  many bytes at most (IO-15), and has a request of its own beside one that takes
  another number. An object of S3 and the same object given as a URL are two:
  the first is asked with signed requests, the second without, and neither is
  given what the other received. A whole object is kept once, and nothing beside
  it, unless its answer did not say its length: then it serves no range, and
  gives way to a whole answer that says it, since it may be cut short. A read
  of N bytes holds 2 N at its peak, what is kept and the copy of the reader, one
  more for each other reader that waits, and leaves N (measured: 128 and 64 MiB
  for 64). What is kept is at most 256 MiB, a setting (D135): beyond it, what
  was used longest ago is dropped, and fetched again if it is asked for again,
  so that no run fails for it. An object of more than a quarter of the limit is
  used and not kept. What an entry counts for is its bytes, its URL and 512
  bytes for what holds it, so that small ones are bounded as large ones are. A
  reader gives its raw bytes back once it has parsed them,
  and asks for nothing twice that it gave back: the catalog does already, read
  by read, since the first 64 KiB of 10,000 files would hold 655 MB (D74); the
  reader of EPT gives back the `ept.json` and each page, and that of COPC each
  page. A page that arrived beside one that could not be read is not parsed:
  that of a COPC file stays in the cache, and that of an EPT dataset is dropped,
  since the server may have sent something else for it too (D171). What is kept
  is part of what EN-23 reserves. The limit is one of what
  is kept, not of what arrives (IO-14).

  A source that joins the request of another, or is served from what is kept,
  learns what the answer said of the object, as from an answer of its own: the
  length, against which a file is checked, its `ETag` and `Last-Modified` (IO-1),
  and whether it was redirected. A source that knows the length does not join the
  request of one that does not, or that knows another; and what is kept of an
  object of another length does not serve it, but is replaced by what its own
  request brings. So with the version of the object (D219): ranges kept of an
  older file serve a source that read that one, and one that knows nothing yet,
  which then finds the newer at the first answer of the server; they do not
  serve a source of the newer file, whose own request takes their place.

  Metadata that nobody waits for any more is not fetched. A reader goes when it
  drops its batch, and when another thread gives its read up, as the catalog
  does (IO-45); the read then ends at once, for its own thread alone. When the
  last reader of a request has gone, in the same step:
  - a request that is queued, or waits for a retry, or was started and not yet
    taken by a thread, is withdrawn: it is never sent, its wait ends (IO-13)
    and its place, if it had one, is free. A request that serves several
    ranges (IO-10) stays, whole, as long as one of them is waited for;
  - one in flight goes on to its end, and holds its place under the limit until
    then, within the bounds of IO-8 for one attempt: it is not retried, and what
    it brings is dropped and not kept, since no reader is left to give it back.
    To close its connection would free the place at once and cost the next
    request a new one; a header is 64 KiB, so that only a server that hangs or
    a very slow link makes the difference (D169).

  A reader that comes later has a request of its own, also while the old one is
  in flight: it is told what the server says now, and is not given a failure
  whose retries were made for others, a time-out that began before it came, or
  something that the server sent before it was well again. What comes to the old
  request goes to nobody: it takes the place of nothing kept, and teaches no
  source a length. The price is one more request where a reader comes back
  before the old one has ended, and a place under the limit for each such
  request until it ends, at most the whole limit: readers that come and go while
  a server is silent leave one each, and once these fill the limit, a read of
  anything else waits until one of them ends, at the latest when its time runs
  out. A request that has a reader left is joined as any other. No reader gets
  an error because others went. Dropping is no failure, and the limit does not
  follow from it (IO-6). Point data belongs to one reader, and its requests are
  withdrawn in the same way when that reader goes or no longer needs them.

  Point data is never kept but by the cache of read units (IO-12).
- **IO-12.** A read unit that several chunks need is fetched once: its bytes are
  kept until the last chunk that needs it, as the plan knows, has decoded it.
  The bytes so kept are limited (default 256 MiB), those of two windows of the
  plan together while both live (IO-50); beyond the limit the units
  needed latest are dropped and fetched again when their turn comes. What is
  dropped so is what no chunk decodes at that moment, the unit whose next chunk
  comes last first, of the window that adds to them. A unit that no chunk has
  decoded yet counts for IO-14, and
  for this limit from then on. A unit is asked for in the place of the first
  chunk that needs it, with one request for those of a chunk that lie close
  (IO-10) and none for two chunks together; one that was dropped is asked for
  again when the chunk that needs it starts, or the one before it, or, while the
  points of that chunk wait for it (IO-50), only once they were let go and it
  comes to the unit. A unit that cannot be read is not asked for again: each
  chunk that needs it is told the same (IO-17). What only chunks need that are
  not read, or not to their end, is not fetched. The bytes of local files are
  not kept: the system does that. Nor are those of a piece that is read in
  several batches, a LAZ file without a usable chunk table (IO-29) or records of
  more than 64 MiB: they are fetched in each pass, which the count of IO-13
  tells. When chunks cut their sources, by a grid, by queries or by themselves
  (EN-12), a unit is also decoded once for all of them, as IO-50 says.
- **IO-13.** The scheduler counts, per host and in total: requests, bytes
  received, connections opened, retries, read units fetched again after IO-12
  dropped them, throttling answers, attempts stopped by IO-14, and time waiting;
  metadata and point data
  are counted apart. The counts are part of the run report (EN-49). A request
  is an HTTP request sent: every attempt, first or retried, counted when it is
  made, and every redirect followed; one request may carry merged ranges
  (IO-10). The count can exceed what servers saw by the attempts that could
  not connect and those on their way when the counts are read. The bytes
  received are those of the bodies of answers, counted as each read of a body
  returns: those of attempts that failed later, the gaps between merged
  ranges, and the short pages of error answers and redirects read so that
  their connection is reused; not headers, chunk framing or TLS, nor a body
  that the client does not read (an answer refused before its body, an unused
  page longer than 64 KiB): the count can be less than what servers sent by
  such bodies and by bytes on their way when the counts are read. A retry is
  an attempt after a transient failure (IO-9); it is counted when its request
  is handed to a thread, a moment before the attempt, and taken off again when
  the run is cancelled before a thread takes it. A throttling answer is a 429
  or a 503, but not a 503 with which S3 gives `OperationAborted` or
  `RequestTimeout`: it says nothing of the load; nor is an empty answer (D176)
  one. An attempt stopped because too much had arrived is neither a failure nor
  a retry, and the request made again for it counts as a request, as its bytes
  do. A read unit fetched again is
  counted when the cache of read units of IO-12, which alone knows that it
  dropped it, asks for it again and says so, or when a chunk begins another
  pass through a piece that is read in several batches. Time waiting is
  the time requests
  spend in the scheduler without being in flight: queued for a place under the
  limit of IO-6, held back by the bytes not decoded yet (IO-14), or
  waiting out a back-off, summed over requests; a wait ends when the attempt it
  precedes starts or when the request is dropped or cancelled, and the counts
  also hold the waits going on when they are read. It is not the time of an
  attempt, which IO-8 bounds. A host is `host:port`; the counters are kept for
  the host of the URL a read names, even when a redirect leads to another, and
  connections for the host they reach. A connection opened is one established
  and ready for requests: TCP, then TLS and a proxy's tunnel when there are. One
  whose handshake or tunnel fails is not counted, and one through a proxy counts
  once, for the host it reaches. Connections cannot be counted apart for
  metadata and point data: one connection serves both. Connections opened are
  counted through the `unversioned` transport API of `ureq`, which its semver
  promise does not cover; QR-12 therefore pins `ureq` to one minor version.
- **IO-14.** The scheduler fetches the read units of the next chunks ahead of
  time, in the order of the chunks: a request has the place that its reader
  gives it, the index of the first chunk that needs it, and requests of one
  place start in the order they were handed over; what has no place, metadata
  among it, goes first. The bytes waiting to be decoded are limited (default 512
  MiB); when the limit is reached no request is issued until decoding catches
  up. What counts is the point data received and not yet decoded, whether or not
  its reader has taken it, with what the requests in flight reserve. A request
  of point data that would pass the limit is not issued, and none that is needed
  later is let past it; the workers, which hold connections, are never blocked.
  There is one exception, so that no reader waits for ever on the bytes of
  another: when a reader blocks, the first request that it waits for is issued,
  whatever is held. Metadata is never held back, by the
  limit of IO-11 either: with a hostile server up to about 2 GiB of it can
  arrive at the same moment (D135). A request reserves the length of its range,
  or that of a whole object once an answer gave it, never more than is read of
  the object at most (IO-15), so that a length a server claims falsely holds
  nothing back. A whole object of unknown length, as every EPT tile is at first
  (IO-40), reserves twice the mean length of the whole objects received from its
  host, which leaves small tiles read as many at once as the limit allows, and
  nothing before the first was received; what a request receives beyond its
  reservation counts as it arrives. To reserve the maximum from the start would
  let 8 tiles
  of 64 MiB in flight, whatever their real size; to hold requests back before
  anything arrived would hide from the rule of IO-6 that requests wait. Twice
  the mean uses about half of the setting, so that fewer than 64 requests are in
  flight once the tiles of a host average more than 4 MiB, with the defaults
  (measured in the review: 200 tiles of 8 MiB in 4.4 s, where 2.8 s without it).

  What arrives beyond the reservations is limited too. Once the bytes held and
  those that requests in flight have received pass the setting, a request that
  has received more than it reserved, and not yet all that its answer announced,
  is stopped at the next bytes it receives when those needed before it fill the
  setting without it, or when a quarter more than the setting is there. What it
  brought is dropped, and it is asked for again in its old place when there is
  room, with the length that its answer gave reserved, or twice what had
  arrived, so that none is asked for without end. Two are not stopped, so that
  no reader waits for ever: one that a reader waits for, and, while nothing is
  held, the one needed first of those in flight. Were that one exempt while
  bytes are held too, a server that sends its bodies one after the other in the
  order of need would get all of them in, each the first in its turn. Ranges,
  whose length is known, are never stopped, so that the nodes of COPC and the
  chunks of LAZ files cost no request more. The rule of IO-6 is not told, and
  nothing of it is a failure or a retry (IO-9). What can be there at most is a
  quarter more than the setting, what the requests in flight reserved then, the
  setting at most, one object at its maximum, and for each reader that waits
  what it waits for: 1.25 GiB with the defaults, tiles of 64 MiB and one reader.
  When a reader waits for a range, that is the length of the range, up to
  `max_unit_bytes` (EN-42) and not 64 MiB. The buffer of a body that arrives can
  take twice what has arrived (EN-42), and what a reader keeps in hand while it
  waits for more is its own. Measured with bodies sent in turn while nobody
  reads: 703 MiB held and arrived with the defaults and 100 bodies of 64 MiB,
  and 8 MiB with a setting of 8 MiB and 64 bodies of 4 MiB. With 64 bodies
  without end that arrive together, of which 4 MiB are read at most, a run that
  reads them takes 38 MiB resident under a setting of 8 MiB, when freed memory
  goes back to the system; what the allocator keeps of it comes on top (D223).
- **IO-15.** Requests ask for no content encoding: they send
  `Accept-Encoding: identity`, and an answer with any value of any
  `Content-Encoding` header other than `identity`, or with a transfer coding
  other than `chunked`, is a final error that names the coding, since its
  bytes are not those of the object. lasr-rs itself inspects status codes. The
  answer to a ranged request is 206 with a `Content-Range` that starts where
  the range does and, when it gives the length of the object, ends where the
  range or the object ends; 416 with `bytes */length` for a range that starts
  at or after the end gives no bytes, and any other 416 is a final error. The
  body of a 206 is read up to the
  length of its `Content-Range` and one byte more, never to the end of its
  framing: a longer body, a `Content-Length` that contradicts the range, or
  chunks that end before the range does are a final error; a connection that
  ends before the range is complete is a lost connection (IO-9). A server
  that ignores `Range` and answers 200 with the whole object is an error,
  except when the whole object was asked for: a request without range, or a
  range from 0 that holds the whole object, as its `Content-Length` shows.
  The body of a whole object whose end only the end of the connection marks
  (neither `Content-Length` nor chunks) is taken, since HTTP cannot tell it
  from a cut connection, but it gives no length (IO-1). Redirects (301, 302,
  303, 307, 308) are followed for plain URLs, at most 10, and never for
  S3 requests. The `Location` is resolved against the URL of the
  request as RFC 3986 section 5.2 says, dot segments removed, and read by
  that RFC alone: an `@` after its host is part of its path or query string,
  which the rule of IO-2 for a URL a user gives would refuse; the redirected
  request keeps `Range` but not the other headers that a request adds, such
  as a signature, and takes its own proxy (IO-16). The body of an answer that
  is not used, an error page or a redirect, is read so that its connection
  is reused only when its `Content-Length` announces at most 64 KiB; any
  other is not read, and its connection is closed. Beyond its body, an
  answer may send no more than 1 MiB (a setting) and a quarter of its body,
  counted on the bytes that arrive from the network from the first read
  from the socket after the headers: chunk framing, trailers, which HTTP
  lets go on without end, and TLS records. The bytes that arrived in the
  same read as the end of the headers, up to one read of 128 KiB, are not
  counted, so an answer may send up to that much more. Past the allowance
  the request fails as final, with the bytes sent beyond the body. Framing
  that costs a quarter of what it frames or less always passes; framing that
  costs a share s above a quarter is refused once the body passes
  1 MiB / (s − 0.25): chunks of fewer than about 24 bytes (from 8 MiB for
  chunks of 16 bytes) and TLS records of fewer than about 88 bytes (TLS 1.3)
  or 116 bytes (TLS 1.2). Such answers are honest but rare; the allowance is
  a setting for them.
  When S3 refuses a request, up to 64 KiB of the body are read, chunked as S3
  sends it, to learn why: the code, the region of the bucket, the size of the
  object. A message names the code when it is one of a list that lasr-rs knows,
  or has the form of a code and is no piece of what signed the request (IO-17),
  and nothing else of the body, in which S3 may send back the session token. A
  416 of S3 says that the range starts at or after the end by its code
  `InvalidRange`, without `Content-Range`: it gives no bytes, and the length
  when the body holds it. When the body does not, it is taken only while no
  length is known, or for a range that starts at or after the length; for any
  other it is the final error of IO-1. A size that the range starts within is a
  final error as well.

  The body of a range is as long as the range at most. How long a whole
  object is may not be known before it is read, and a server may send without
  end: whoever reads one whole, remote or local, says the most bytes that it
  takes. A longer object is a final error, which names the object and that
  number and is not retried: before its body when its `Content-Length`
  announces more, else once that many bytes and one more arrived; a local file
  before it is read. The bytes read until then are counted (IO-13). Reads of
  one object that take different numbers are requests of their own (IO-10), and
  metadata that is kept is refused to a read that takes less than it holds
  (IO-11). Once the length of an object is known, a whole read whose end only
  the end of the connection marks is held against it: a shorter body is a lost
  connection (IO-9), a longer one an object that changed (IO-1). An HTTP/1.0
  answer 200 or 206 in chunks, which that version does not have, is a final
  error; any other status keeps its meaning.

  Each kind of file that is read whole has its number (D109): 16 MiB for an
  `ept.json`; 32 MiB for a page of its hierarchy; 64 MiB for a tile, a setting
  (`max_tile_bytes`); 512 MiB for a remote `.vpc` file, a setting
  (`max_vpc_bytes`), and 2 GiB for a local one; and for a `.lax` file, which is
  local, what an index of as many points as its file holds can take, 32 bytes a
  point and 64 (IO-48): a longer one is not used, with a warning. The error
  names the setting where there is one, and for a remote `.vpc` says that the
  file can be downloaded. The certificate bundles of IO-16 are read up to
  16 MiB. The HTTP client's own default body limit, one number for every
  answer, does not apply.
- **IO-16.** Proxies come from the environment: `HTTPS_PROXY` for `https`
  URLs, `HTTP_PROXY` for `http` URLs, and `ALL_PROXY` for both when the
  variable of the scheme is absent. Lower-case names (`https_proxy`,
  `http_proxy`, `all_proxy`, `no_proxy`) are accepted; when both forms of a
  name are set, the upper-case one wins. A variable set to an empty value
  counts as absent. `NO_PROXY` is read as curl 7.86 and later reads it, which
  is how lasR reads it through GDAL: `*` matches every host; an IP address,
  or a network in CIDR form (`10.0.0.0/8`, `fd00::/8`), matches addresses
  only, since names are not resolved for it; any other entry is a name that
  matches that host and the hosts of its domain, with or without a leading
  `.` or `*.`, case ignored; an entry with a port matches nothing. The
  prefix length of a network is digits only. An IPv4 address and an
  IPv4-mapped IPv6 address (`::ffff:10.0.0.1`) are different addresses for
  it, and a host with a zone identifier (`fe80::1%eth0`) is not an address
  and is matched as a name. Only HTTP
  and HTTPS proxies are supported: a SOCKS proxy is an error that names its
  variable, not its value, which may hold credentials. Through an HTTP
  proxy, an `http` URL is requested in a `CONNECT` tunnel to its port, 80 by
  default, never in absolute form, as `ureq` 3.6 does; a proxy configured to
  allow `CONNECT` to port 443 only refuses it (OQ-31). The credential
  endpoints of IO-19 never go through a proxy. Server certificates are
  checked against the public roots bundled from `webpki-root-certs` plus the
  certificates of the PEM bundles named by `SSL_CERT_FILE` and
  `AWS_CA_BUNDLE`, when they are set (D20). The bundles are read when the
  first remote location is opened, so a run over local files never reads
  them; a bundle that cannot be read, holds no certificate, or holds one
  without the structure of an X.509 certificate is an error that names it.
- **IO-17.** A read unit that a hierarchy lists and that cannot be read fails
  the run. With `--allow-missing` one that is missing, in the sense below, is
  skipped with a warning, and the run report lists it (EN-49): a missing tile
  with the point count its hierarchy gave; a missing hierarchy page other than
  the root with its key and a null point count, since its parent holds only −1
  for it. A missing root page is always an error. lasR always warns and
  continues (section 12, V14; D15).
  Of the pages of one dataset or file the first 1,000 by key are named, and the
  number of the others is given beside them (D147): a hierarchy can name
  millions that are not there. So with the tiles of an EPT dataset, for whose
  others the sum of their points is given too (D160). The list and the counts
  come together (`SkippedUnits`, `MissingPages`), so that no report takes the
  one for the whole. A tile counts once, however many chunks need it. Once it
  was left out it is asked for no more and given to nobody, the probe tile
  included, which is in memory, and a tile that was asked for before and arrives
  later; a chunk that was given it before keeps it. For that the key of each is
  kept, and whoever reads its node can ask whether it was left out, named or not
  (`EptDataset::is_left_out`). A million absent tiles took 57 MB so, where the
  whole list took 618 MB (one run each, release build).
  Missing is only data that is absent or that may not be read, or that is there
  and damaged. An error that leaves open whether the data is there ends the run
  with its cause, with `--allow-missing` as without, for remote sources and
  local files: the result would otherwise lack data that exists (D145, D149,
  D154, D162, D163, D165, D171, D172).
  `Error::concerns_run` says it for every error, and each reader that skips
  units asks it; so does the engine with `--keep-going` (EN-44).

  | What the read met | It ends |
  | --- | --- |
  | 404 or 410 | the unit |
  | 403 for a URL without a query string, or with an empty one, a `?` with nothing after it: a server says that the unit may not be read, and S3 says it too of a missing key when the caller may not list the bucket | the unit |
  | 403 for a URL with a query string, the link given or one that a redirect led to (D158): its signature may have expired (D154) | the run |
  | 416, unless it shows that the range starts at or after the end, which gives no bytes (IO-15): nothing is asked for past the length that is known, so that the object changed (IO-1) or the server is wrong and the data is there; when no length is known, nothing tells whether it is | the run |
  | An object longer than its reader takes (IO-15, D109) | the unit |
  | A tile, page or node that arrives and is damaged or cut in the store itself: it does not decode, or holds other points than its hierarchy counts | the unit; what a damaged COPC hierarchy means is D84 |
  | A node of a COPC file, or a tile of an EPT dataset, with points outside the cube of its node, once a query left out others by their cubes (IO-34, IO-40; D132, D161) | the run |
  | A remote tile that does not begin as a LAS file (`LASF`), such as a sign-in page sent with 200 (D163) | the run |
  | A remote EPT hierarchy page that does not begin as a JSON object, such as the same sign-in page (D165) | the run |
  | A remote EPT hierarchy page that is a whole JSON object none of whose members is named like a node, such as `{"error": "session expired"}` (D171) | the run |
  | A node of a COPC file or a LAZ chunk that is longer than the memory budget (EN-42, D217, D221) | the run |
  | A remote LAS or LAZ file, COPC among them, that does not begin with `LASF` (D172); one that begins so and is damaged, and any local file that is no LAS file, are errors of that file | the run |
  | A local file that is not there, may not be opened, is no regular file, or has a name that the system does not take (D162) | the unit |
  | Any other error of a local file: no descriptor or memory left, a disk that fails, a time-out, a network mount or drive that went away, a file in use on Windows, a file that was written to, cut or added to since it was opened, one that is gone or is another one when it is opened again (IO-5), a loop of symbolic links, any error met once it is open (D162) | the run |
  | After the retries of IO-9: servers that give different versions of the object (IO-1), a timeout, a lost connection, a name that does not resolve, a host that cannot be reached, 408, 429, 500, 502, 503, 504, an answer with 200 and no byte in place of a tile or page of an EPT dataset (D176) | the run |
  | TLS and certificates, a proxy that refuses, 407 | the run |
  | A body that is cut or does not match its length, as `Content-Length`, chunks, `Content-Range` or the length known show it, an answer that breaks HTTP or IO-15, a server that ignores `Range` | the run |
  | An object that changed while it was read: its length, or its `ETag` or `Last-Modified` and its first bytes (IO-1) | the run |
  | 401: the credentials that the server asks for are not there or are wrong, which is of every request | the run |
  | 400, which some servers answer to a signature that has expired (D154), and any other status, a redirect that leads nowhere | the run |
  | S3 access that is set up and does not work, or that version 1 does not support (IO-19, IO-20) | the run |
  | A cancel, or a panic of the scheduler, of a request (D130) or of what reads a header (EN-43) | the run |
  | An EPT dataset whose hierarchy is too large (IO-39, D159), or whose tiles do not hold the points of their nodes (IO-40, D132) | the run |

  What a server sends with success is judged by how it begins, before anything
  else is made of it. A LAS or LAZ file, a tile among them, begins with the
  four bytes `LASF`. A page of an EPT hierarchy begins with `{`, after a
  byte-order mark and the white space of JSON, which its parser passes over
  too. Anything else ends the run: fewer than four bytes of a tile, white space
  alone, an array, a string or a number for a page, data compressed with gzip,
  which is not read. What begins as it should and is wrong further on is damaged
  and is the unit's, but for a page that names no node (D171).

  That is asked only of a page that cannot be read, so that no page of a sound
  dataset is refused by it. It must be whole, valid JSON to its end, and an
  object none of whose own members has a name of the form `D-X-Y-Z`, four runs
  of digits. One such name makes it a damaged page, whatever the others are,
  whatever its value is, and also when no octree has the node, as `99-0-0-0`;
  names inside of values do not count. An object without members names no node
  either. In place of the root page `{}` is the page of a dataset without
  points (IO-44), and stays one; any other page lists its own node in every
  sound dataset (IO-39), and there `{}` ends the run. A message in JSON that is
  cut is a damaged page, and so is a template such as `{{ login }}`, which
  begins with `{` and is no JSON.

  An answer without a byte in place of a tile or a page may be that of a gateway
  in trouble for a moment. It is a transient failure of the request
  (`Failure::Empty`), retried like a 503 (IO-9, D176), and ends the run when it
  stays empty: the message says so, with the attempts. It may also be a file
  whose upload was broken off, which costs the same few requests. So for an
  empty body framed by a `Content-Length` of 0, by chunks or by the end of the
  connection alone, which may as well be a cut; a body that ends short of the
  length announced is a lost connection, as ever. Nothing of an empty answer is
  learned or kept, not even the length of 0, which the next answer would
  contradict (IO-1). It is of tiles and pages alone: a remote LAS or LAZ file
  that is empty ends the run at once (D172), and an empty `ept.json` or `.vpc`
  file keeps the source from being opened, without a retry.

  The rules of the answer come first (IO-15): a body in an encoding that was
  not asked for or cut short is a failure of the request, and one longer than
  its reader takes is of the unit, whatever it begins with. The error
  (`Error::NotTheFile`) names the file, tile or page and says what came, a page
  of HTML, say, its length and what that may mean, and shows nothing of it,
  neither names nor values: so for an error of S3 in XML sent with 200, whose
  code is not read. The answer is not kept, so that a page is asked for again
  when it is read again, and nor are the other pages of its depth that were
  asked for with it, since the same may come for them. So it is after any error
  of a page that is of the run. Of a remote dataset the error of a page that is
  of the unit, one that is not there, may not be read or is damaged, is kept for
  the run without the page: each later query that needs the page is told the
  same, and nothing is asked for again (IO-12). The other pages that were asked
  for with it are read again when a query needs them. Of a hierarchy that is too
  large no page is read again (D159). The query waits for none of them: those
  that arrived are forgotten, those not yet sent are withdrawn, and what those
  in flight bring goes to nobody, so that the next query is not given it (IO-11).
  Such an answer ends the search for the probe tile too, and the read of a tile
  that was read well before, or that was asked for before another reader left it
  out. The root page is never left out, so that there only the kind of the error
  changes. What stands in place of an `ept.json` or of a `.vpc` file keeps the
  source or the catalog from being opened, as before (IO-37, IO-46); for an
  `ept.json` that does not begin as a JSON object the message says the same of
  what came.

  A local file is what it holds: a tile or page of a local dataset that is
  none, an empty one too, is damaged and is the unit's, and a local file that
  is no LAS file is an error of that file. D163, D165, D171 and D172 speak of
  what a server sends, and D162 of a file that cannot be read. The location
  tells them apart.

  D172 holds wherever the header of a remote LAS or LAZ file is read. A catalog
  stops at its first error in any case (IO-44), and the message serves a user
  who gave the URL of a web page. `lasr info` names the file and goes on with
  the others (D104, CL-4): `Error::ended_run`, which it asks, is false. The
  error matters with `--keep-going`, for a file that is opened after the catalog
  was built, as one that a VPC describes (EN-44). A sign-in page is taken for
  the file, and judged so, when its `Content-Length` shows that it is no longer
  than the first 64 KiB that are asked for; in chunks, without a length or
  longer it is the answer of a server that ignores `Range` (IO-15), which ends
  the run too. The later reads of a file, the pages and nodes of a COPC file
  among them, are ranges of it: a sign-in page with 200 is no answer to a range
  (IO-15), and ends the run.

  A refusal of S3 is told by its code first. The codes are those of its API
  reference ("Error") that a GET of an object can meet, `UserSuspended`, which
  other stores send, and `InvalidTokenId`, which MinIO and its fork send for
  `InvalidToken`:

  | About | Codes | It ends |
  | --- | --- | --- |
  | The object | `AccessDenied`, `InvalidObjectState` (archived), `InvalidURI`, `KeyTooLongError`, `NoSuchKey`, `NoSuchVersion` | the unit |
  | The range | `InvalidRange`, when IO-15 does not take it for the end of the object | the run |
  | The server at that moment | `InternalError`, `OperationAborted`, `RequestTimeout`, `ServiceUnavailable`, `SlowDown`, after the retries of IO-9 | the run |
  | The credentials | `ExpiredToken`, `InvalidAccessKeyId`, `InvalidSecurity`, `InvalidToken`, `InvalidTokenId`, `MissingSecurityHeader`, `SignatureDoesNotMatch`, `TokenRefreshRequired` | the run |
  | Their account | `AccountProblem`, `AllAccessDisabled`, `InvalidPayer`, `NotSignedUp`, `UserSuspended` | the run |
  | The clock | `RequestTimeTooSkewed` | the run |
  | The bucket or its region | `AuthorizationHeaderMalformed`, `InvalidBucketName`, `NoSuchBucket`, `PermanentRedirect`, `TemporaryRedirect` | the run |
  | How requests are made | `InvalidArgument`, `InvalidRequest`, `MethodNotAllowed`, `NotImplemented` | the run |

  Those of the region end the run only when IO-21 finds no region to follow,
  and those of expired credentials when IO-19 finds no others. Without a code,
  or with one that is not in the table (an answer without a body, a proxy,
  another store), the status and the body decide:

  | Answer without a known code | It ends |
  | --- | --- |
  | 403 without a body | the unit |
  | 403 with a body: another store gives a reason that lasr-rs does not know, such as `SecurityTokenExpired`, which may be the credentials | the run |
  | Any other status | as in the first table |

  The message shows a code that is not in the table when it has the form of
  one, letters and dots, 64 at most, and is no piece of what signed the
  request; else it says that the reason is not known. A body that is lost on
  the way says nothing: the request failed as with any lost body, and is
  retried (IO-9). A code of the object that comes with a status which IO-9
  retries is retried like it, and then ends the run: the answer contradicts
  itself, and the object may be there. An error for a URL with a query string
  says for 400, 401 and 403 that its signature may have expired, and shows
  nothing of it (IO-4).

  Two cuts cannot be seen, since HTTP does not tell them from an answer that is
  complete: those of a body whose end only the end of the connection marks,
  with neither `Content-Length` nor chunks. A whole object cut so, while its
  length is not known, arrives as a shorter object and is judged by its content:
  a tile that begins as LAS, or a page that begins as a JSON object, is then
  taken for one that is damaged in the store.
  A refusal of S3 cut so is judged by what is left of it: a 403 of which nothing
  is left, and a 404 whose code is lost, count as a missing unit, whatever the
  code was. S3 itself frames both.

  A local error is told by its kind and by whether the file was being opened or
  read. A network mount that went away whole may leave an empty directory, or on
  Windows a path that is not found: its files are then not there, and no error
  tells them from files that never were.

  The scheduler gives each read of a batch its own bytes or its own error,
  after the retries, and goes on with the others; the reader decides, and
  cancels the run when the unit fails it.

When the I/O of a run is cancelled (EN-43, EN-45), no request starts or is
retried any more, every read that waits for the scheduler ends at once with an
error that says the run was cancelled, and the HTTP client closes every
connection it holds: a request blocked on its connection, for bytes or to send
them, in a TLS handshake or a proxy's tunnel, ends at once; one that resolves a
name or opens a TCP connection ends within those timeouts of
IO-8, 20 s with the defaults, and its result is dropped. On Windows, shutting
a socket down does not wake a thread that waits for bytes on it: such a request
ends when the server closes its side, as one does that reads the connection,
and at the latest at the idle timeout of IO-8, 30 s with the default (D177).
Until then each such request, at most as many as the ceiling of IO-6 lets be in
flight, 64, keeps its thread, its connection and what it received of its body.
The reads that wait for it have their error at once all the same, and the
program does not wait for the thread when it ends. Local files are not
concerned (IO-5). A panic in an attempt, a defect, ends that request
with a final error that says so (EN-43): its place under the limit is
given back, every read waiting for it gets the error, metadata included,
and the scheduler goes on. A panic in the scheduler's own bookkeeping, which
may leave it half updated, cancels the run instead (D130): requests in flight
are ended as above, and every read that waits or comes later ends with a
error of its own kind that says that the scheduler panicked and gives the
panic's message, cut at 300 characters, not that the run was cancelled. Of
several panics the first is the one reported. So it is on a thread of the
scheduler and on that of a reader that hands reads over, takes their bytes or
drops them, which then goes on. A run that was cancelled before stays
cancelled, and says so.

Phase 0 found that several defaults of `ureq` 3.6 work against the
requirements of this section, and `docs/benchmarks.md` lists them with what
the engine must set: 3 idle connections kept per host (IO-7); no timeout
(IO-8); answers decoded as gzip whatever was asked when the `gzip` feature is
compiled in, a body limit of 10 MB, and `Authorization` dropped on a redirect
that is followed (IO-15); proxy variables applied to every scheme, read when
the agent is built, and no `SSL_CERT_FILE` (IO-16). Building P1-5 found more,
recorded there too: an idle pool of 10 connections in all besides the 3 per
host; a read timeout that bounds each read but not the answer (D33); reads
that go on inside one call as long as the bytes give no body, trailers
without end, chunk framing, a TLS record not yet complete, so that the
bounds of IO-8 are measured below TLS; a body read to the end of its
framing, whatever its `Content-Range`; a name that does not resolve
reported as an I/O error of no kind; `CONNECT` for `http` URLs through a
proxy; and URLs with their query string at the trace level of its logs
(IO-4).

### 5.3 S3

- **IO-18.** S3 requests are signed with Signature Version 4, implemented in
  this project together with SHA-256 and HMAC. The signature is in the
  `Authorization` header and covers `Host`, `Range` and every `x-amz-*`
  header; the hash of the payload is that of an empty one. The key of an
  object is encoded once and its path is not normalised. A request is signed
  for each attempt: a signature holds for 15 minutes.
- **IO-19.** Credentials are looked up in this order:
  1. none, when `AWS_NO_SIGN_REQUEST` is `YES`;
  2. the environment: `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`,
     `AWS_SESSION_TOKEN`;
  3. the shared credentials and config files, for the profile in
     `AWS_PROFILE`, else `AWS_DEFAULT_PROFILE`, else `default`: static keys
     only, both keys and the token from one file, the credentials file
     first. The files are those of `AWS_SHARED_CREDENTIALS_FILE` and
     `AWS_CONFIG_FILE`, else `.aws/credentials` and `.aws/config` in the home
     directory;
  4. the container endpoint, `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` or
     `AWS_CONTAINER_CREDENTIALS_FULL_URI`, with the token of
     `AWS_CONTAINER_AUTHORIZATION_TOKEN` or its `_FILE` form (ECS and EKS).
     As AWS documents, the relative URI goes before the full one and the
     file before the token; the file is read again for each renewal. Over
     plain HTTP, a full URI names this machine or an address of ECS or EKS.
     An attempt has 2 s, and a transient failure is followed by two more
     attempts at most, each after a pause of 1 s;
  5. the EC2 instance metadata service, version 2, unless
     `AWS_EC2_METADATA_DISABLED` is true. This probe has a 1 s timeout, its
     requests together, one attempt, no proxy. When it gets no token there is
     no service, and when the service answers the list of roles with a 404 or
     nothing the instance has no role: either is remembered for the run.
     A service that `AWS_EC2_METADATA_SERVICE_ENDPOINT` names must give a
     token: when it does not, that is an error, as below (D96).
     The service is at the address that
     `AWS_EC2_METADATA_SERVICE_ENDPOINT` or
     `AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE` gives.

  When nothing is found, requests are sent unsigned. A source that is set up
  and cannot be used is an error that names it, never a step to the next source
  (D50): one key without the other, a profile that is named and does not exist,
  a file that a variable names and is not there, a shared file with a line that
  is not a comment, a section or a setting or that gives a setting twice, a
  container endpoint that fails, a metadata service that gave a token and then
  fails in any way. The error of an endpoint is kept for 30 s, then the
  endpoint is asked again; the shared files are read once, and what is wrong
  with them is an error for the whole run. A source found earlier hides it,
  with one exception: the shared files are read for the region and the endpoint
  (IO-21) as well as for keys. Complete keys in the environment therefore do
  not hide a profile or a shared file that cannot be used; they do together
  with a region (`AWS_REGION` or `AWS_DEFAULT_REGION`) and an endpoint
  (`AWS_ENDPOINT_URL_S3`, `AWS_ENDPOINT_URL`, `AWS_S3_ENDPOINT`, or
  `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS`). The same holds for requests that are
  not signed: `AWS_NO_SIGN_REQUEST` hides every source of credentials, not the
  region and the endpoint. For both kinds of run the error of a shared file
  names the ways out: a region, with the endpoint in `AWS_ENDPOINT_URL_S3` or
  `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS=true` when it is AWS itself (D54).

  Temporary credentials are renewed 5 minutes before they expire, by one
  thread; until the last minute the others go on with those at hand. After a
  failure the next attempt is made 30 s later, and the failure is an error
  once the credentials have expired. Credentials that an endpoint gives after
  they have expired are an error too. When S3 refuses the credentials of a
  request (`ExpiredToken`, `InvalidToken`, `InvalidTokenId`,
  `TokenRefreshRequired`), their endpoint is asked for others if they are still
  the ones at hand, also when it gave them a moment ago, and the request is
  signed again, once, with what it gives. However many requests S3 refuses, it
  is asked for that reason once in 30 s. Until these are over, the credentials
  it gave last are used on: the read that S3 refuses fails, with what S3 said,
  and one of a bucket that takes them does not. When the endpoint fails instead
  of giving any, its failure is the error of every read for the 30 s. The
  environment and the shared files have no others, and the read fails. When the
  clock of the machine is more than 15 minutes off, S3 refuses every signature,
  and the message says that it is the clock. What an endpoint sends is read up
  to 64 KiB, and a shared file up to 1 MiB; a file that is not a regular one,
  which could make a read wait, is not read, but for the null device.

  No message shows what a variable, a shared file or an endpoint holds, the
  path that a variable gives and the name of a profile included, since a
  secret may have been put in the wrong place: it names the variable, or the
  file and the line, and what is wrong. One thing that a server sends is
  shown: the names its certificate is for, which are public, when TLS refuses
  the certificate.
- **IO-20.** A setup that version 1 does not support fails with a message that
  names it, instead of an unsigned request: a profile with `role_arn`, whatever
  keys it holds; a profile without static keys that has `sso_*`,
  `credential_process`, `login_session`, or a setting of a role that it does
  not name (`web_identity_token_file`, `credential_source`, `source_profile`);
  or the variables `AWS_ROLE_ARN` and `AWS_WEB_IDENTITY_TOKEN_FILE` (OQ-11).
  Beside the settings of the second case complete keys are used, with a warning
  that names the settings passed over (D51); keys are complete when one of the
  two files holds both for the profile, and one key alone in a file is an error
  (D50). The variables are refused before the shared files are read, where the
  AWS SDKs would use them; `AWS_ROLE_ARN` alone, which does nothing for them,
  only when nothing else gives credentials. Such an error, and any other of
  S3 access, ends the run also with `--allow-missing` (IO-17, D145).
- **IO-21.** The region is `AWS_REGION`, else `AWS_DEFAULT_REGION`, else the
  region of the profile, else the one the bucket reports when it refuses a
  request with 301, 307 or 400 (`x-amz-bucket-region`, else `Region` in the
  body): the request is sent again, signed for it and at S3 itself to the host
  of that region, and so is every later one for the bucket. A region that is
  given and is not the bucket's gives way to it at S3 itself, for that bucket,
  with one warning that names both; at a custom endpoint it holds, and the
  refusal is an error that names the other (D98). Before it is known, and for a
  store that needs none, requests are signed for `us-east-1`; the region
  `aws-global` says that it is not known. The endpoint is
  `AWS_ENDPOINT_URL_S3`, else `AWS_ENDPOINT_URL`, both ignored when
  `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS` is true, else GDAL's `AWS_S3_ENDPOINT`
  (a host and port, with `AWS_HTTPS` and `AWS_VIRTUAL_HOSTING`, which both
  default to true, as in GDAL: "Defaults to `YES`" and "Defaults to `TRUE`",
  GDAL documentation, virtual file systems, `/vsis3/`; or a URL, whose scheme
  goes before `AWS_HTTPS`, as in GDAL 3.11). Without a variable, it is the one
  of the profile (D52): the `endpoint_url` for `s3` in the section that its
  `services` names, which must exist, else its own `endpoint_url`, unless
  `ignore_configured_endpoint_urls` is true in the profile and the variable of
  that name is not set. A bucket is named as the origin of the endpoint does it
  (D53): in the name of the host for `AWS_S3_ENDPOINT` and for S3 itself, in
  the path for the two variables of AWS and the profile; `AWS_VIRTUAL_HOSTING`
  goes before both. A bucket name with dots, and an endpoint that is an IP
  address, always use the path. `AWS_REQUEST_PAYER=requester` adds the
  requester-pays header. The variables that are yes or no take `YES`, `TRUE`,
  `ON`, `1` and `NO`, `FALSE`, `OFF`, `0` in any case; anything else is an
  error. What S3 itself has and lasr-rs does not know is refused by name, until
  an endpoint is given: FIPS and dual-stack endpoints (`AWS_USE_FIPS_ENDPOINT`,
  `AWS_USE_DUALSTACK_ENDPOINT` and the settings of the profile), the regions
  whose hosts are neither in `amazonaws.com` nor, for China, in
  `amazonaws.com.cn` (`eusc-*`, `us-iso*`, `eu-iso*`), and directory buckets
  (S3 Express One Zone), which take another signature.

### 5.4 LAS

- **IO-22.** Read LAS 1.0 to 1.4, point formats 0 to 10 (wave packets dropped,
  DM-4). LAS 1.5 is refused with a message that names the file and says that
  LAS 1.5 is not supported (V20, D14). Another version, and a point format
  above 10, are refused with a message that names them (D37; lasR warns and
  reads, V70).
- **IO-23.** Records of the input are passed to the output unchanged and in
  their order, except: the records the writer rebuilds (LASzip, COPC,
  projection, extra bytes), each of which takes the place of the record of the
  source it replaces, those without one following the others in the order extra
  bytes, WKT, LASzip, as in lasR; the `LAStools` records with an identifier
  below 2000 and the `lastools tile` record, which lasR drops too (LASlib drops
  them when it reads); the `liblas` copy of the WKT record when a WKT record is
  written (D17; lasR keeps it, V50); and waveform data. The GeoTIFF key records
  follow IO-26. lasR copies every other record, with descriptions cut to 31
  characters. The payload of an extended record is read only when a writer needs
  it. Of a file with more than 1,000 extended records only the first 1,000 are
  passed on: the others are never listed (IO-33, D134), and the warning of the
  reader says that a written file lacks them. The header of a written file holds
  `lasr-rs <version>` as its generating software and an empty system identifier
  (lasR writes `lasr with LASlib`). The extra-bytes record is rebuilt as lasR
  rebuilds it: one descriptor per typed attribute (DM-3), with its data type,
  its own name and its description; option bit 3 when the scale is not 1 and bit
  4 when the offset is not 0, the scale and the offset in the first of their
  three slots, the other slots, and the slots of an option not set, holding 1
  for scales and 0 for offsets; no-data, minimum and maximum cleared with their
  option bits; every reserved byte 0. Opaque descriptors are copied (DM-3).
  Bytes that no descriptor covers come last in a record, after an attribute that
  a stage added. When not all descriptors of a source were read (DM-3, D166),
  or an extended record of them was too long to be, a copy whose extra bytes
  are all there as they were keeps the extra-bytes records of the source to the
  byte, where they are, and makes none. When a stage added or removed
  attributes, and the bytes without descriptor are still among them, the
  descriptors that were not read follow, unchanged, those that are written, as
  their bytes follow; when the points have no such bytes, removed or never
  there, those descriptors are left out, as others without bytes are (D39). An
  extended record that was not read cannot follow others: it is then left out,
  with a warning. An attribute that a stage adds under the name of a descriptor
  that was not read is an error at plan time. In a file whose points come from
  several sources the descriptors that were not read are always left out, those
  in an extended record too, since only the first source is known to have them
  (D174): the bytes stay where they are, without descriptor, and a warning
  gives the number of the attributes whose bytes the points hold and the names
  of the first 8. A copy that keeps the records of its source keeps their
  minimum, maximum and no-data values too, but those of an attribute whose
  values a stage wrote, which are cleared with their option bits. When more than
  5,461 attributes are written the warning of DM-3 is given for the written file.
  A name or a description that the source gave in bytes that are not UTF-8 is
  written back as those bytes. A name longer than the 32 bytes of its field is
  cut to 31 at most, at a character, with a warning (D60, V90); a longer
  description is cut. A typed attribute is always the first descriptor of
  its name: a reader gives the name to the first (D34) and lasR shows the values
  of the last (V67), so that a new attribute could be read with the bytes of
  another. Two attributes that would be written under one name, cut or not, are
  therefore an error at plan time, as when a stage removes the first attribute
  of a name that a source gives twice and another adds one of that name; the
  plain copy of such a source keeps its descriptors as they were. So does that
  of a source with several attributes of one alias (D127), each of which a
  reader keeps under a name of its own, in whatever order they are written; an
  attribute that a stage made under the name of the alias is refused beside
  them. When a stage only removes the first, the bytes of the second stay with
  their descriptor (D26), and a reader of the written file finds an attribute of
  the name that was removed, with the values of the second (lasR writes one that
  holds 0): the plan gives a warning that says so. A name that is empty
  or holds a NUL, which ends it, is an error at plan time too. More than the 341
  descriptors that one record holds go into several, one after the other (V91).
  An attribute that PDAL takes for one of its own dimensions, such as `z` or
  `class`, keeps its name, and one warning per run names it and says that PDAL
  will show its values in the place of the dimension's (D141).
- **IO-24.** The header reader tolerates the defects below; each produces a
  warning that names the file:
  - the legacy and the 64-bit point counts disagree: the count that matches
    the records the file holds is used, else the 64-bit one (V27). For a LAZ
    file a count matches when the chunk table allows it: with n chunks of a
    fixed size s, a count above (n − 1) × s and at most n × s; with chunks
    of variable size, the sum of their counts. The chunk table is then read
    when the file is opened;
  - the file holds more records than the count says: the count is used, as
    lasR and PDAL do. For a LAZ file, the warning is given when the chunk
    table shows more points: when whole chunks lie beyond the count, and,
    for chunks of variable size, whose counts the table gives, when the
    count ends within a chunk. A count that ends within a chunk of a fixed
    size is read without one: the table does not give the count of the last
    chunk (lasR fails on a file of point-wise chunks whose count ends
    within one, V73, D42). A LAZ file whose header counts no point is no
    exception: its chunk table is read, and when it cannot be used, point
    data that hold a first point at least give the warning, as a writer
    that was interrupted leaves them. It reads as empty;
  - the extra-bytes record is malformed or describes bytes the point records
    do not have (lasR issue 117). A typed attribute that the records do not
    hold whole reads as 0 (DM-3), at most 16 of them, so that the memory a
    read allocates stays bounded by what the file holds: 16 attributes of
    at most 8 bytes add at most 128 bytes a point. The others, and the
    opaque bytes the records do not hold, are dropped, and the warning
    names those read as 0 and counts those dropped (D39; lasR keeps them
    all, V72);
  - the header counts more variable length records than are present, or a
    GeoTIFF key directory counts more keys than it holds;
  - the file holds several GeoTIFF key directories, its CRS is that of the
    first, and a later one disagrees (DM-35, D155): one warning for a file,
    which gives the CRS used and that of the first directory that differs. It
    comes when the extended records are listed, if there are any, since one of
    them may hold a WKT;
  - as LASlib tolerates them: a variable-length record whose payload runs
    past the start of the point data, cut there; a header of LAS 1.3
    shorter than 235 bytes, read without a start of waveform data;
    extra-bytes records that are not a whole number of descriptors, whose
    bytes after their last whole one are ignored;
  - the file holds more than 5,461 extra-bytes descriptors, of which the first
    are read (DM-3, D166);
  - a point record length shorter than the point format needs, when the
    size of the point data is exactly the point count times the length the
    format needs: the field is taken to be wrong, and the records are read
    at that length, the warning saying that the size is the only evidence
    (D36). Shorter records followed by stray bytes that make up the
    difference have that size too, and are then read misaligned, as lasR
    reads them;
  - the WKT that is the CRS of the file is longer than 100,000 bytes: it is
    kept as text and not parsed (D75). The warning comes when the extended
    records are listed, since no other record can hold such a WKT;
  - a file seems to be cut short, or what says where its last parts are is
    damaged (D178). The file is read as without the warning, which is given
    when the file is opened, by a run and by `lasr info`, from the bytes and
    the length that this brought: nothing is read for it. It is one of two:
    - a LAZ file with points, whose chunk table should start, by the offset in
      the first 8 bytes of the point data, where less than the first 8 bytes of
      the table are left before the end of the file, or which ends within those
      of the offset. The warning says where the table should be and how long
      the file is, and that reading the points may fail. That the points are
      read as one sequential unit is told by the warning of IO-29 once the
      units are listed;
    - a file, compressed or not, that does not hold its extended records whole,
      and does not have the first warning: one of them should start so near the
      end or beyond it that its header does not fit, or its header is among the
      bytes at hand and its payload runs past the end. The warning names the
      first such record, says that the extended records cannot be read, and
      whether the points can. They can when the file is not compressed, or has
      its chunk table where it should be, whole when its chunks are of variable
      size; not those of a COPC file, whose hierarchy is such a record. Where
      the records are asked for, as by `lasr info` (D103) or for the CRS
      (IO-33), the error of listing them comes in place of the warning.

    So nothing is said when the length of the file is not known, as when the
    server never gives it; when what shows the cut lies beyond the first 64 KiB
    (IO-33), the offset of the chunk table or the header of an extended record,
    and the file does not end before it; or when the cut leaves the first 8
    bytes of the table and no extended record follows: then the warning of
    IO-29, or the error of the read, comes with the points. They tell
    nothing of an extended record whose header lies beyond them: a file
    longer than 64 KiB that is cut in the payload of such a one is read
    without a word by a run that does not ask for the records. Nor is a cut
    told that falls in the waveform data behind the points of a LAS 1.3
    file, which are not counted as an extended record. No cut makes an
    offset that is the start of the point data (IO-29), −1, or another before
    the first chunk, and a file compressed without chunks has no table: they do
    not get the first warning. A COPC file is told as any LAZ file is, and the
    error of its reader comes later, unless only the offset of the table is
    wrong, which that reader does not need. A file that ends before its point
    data is an error, as below. For a tile of an EPT dataset the warning comes
    when the tile is opened, among those of the dataset; what a tile that cannot
    be read does is not changed (D15, D163).

  The point data are the bytes from the offset to the point data to the
  extended records or the waveform data, when the header places these
  after the point data in the file, else to the end of the file; the
  records a file holds, for the first two, are the complete records of the
  point data. A count larger than the complete records before the end of
  the file, and a truncated last record, are errors, as in lasR. So are a
  header that contradicts itself or the file (an offset to the point data
  below the header size or beyond the file, a header size below 227 bytes,
  or below 375 in LAS 1.4); a scale of 0 or not finite, or an offset not
  finite (D35; lasR warns and reads every coordinate as the offset, V68);
  and a point record length shorter than the format needs when the size of
  the point data is not the count times the format's length, when the
  length of the file is not known, or in a LAZ file, whose LASzip record
  must list items that add up to the record length (D36, IO-29; lasR reads
  misaligned values, then fails, V69, but refuses such a LAZ file when it
  opens it: "point has size of 27 but items only add up to 28 bytes", run
  in the reference image on a copy of `Example.laz`). For a LAZ file a
  count beyond what its chunks hold (above n × s, or the sum of the counts
  of variable-size chunks), or beyond what its bytes can hold (D43, IO-29),
  is an error when its units are listed, and so
  is a chunk that holds fewer points than are counted in it, when it is
  decoded, as in lasR.
  Extended records are listed when they are needed (IO-33): a header that
  counts more extended records than the file holds, or whose extended
  records run past its end, is an error then, where LASlib fails when it
  opens the file. Each reading of a file, opening it and listing its
  extended records, gives every kind of warning that occurred, at most 4 of
  each kind in the order they were made, and for a kind that occurred more
  often one warning that counts those not given. A file that cannot be read
  safely is an error, never a crash.
- **IO-25.** Output format and version follow lasR (`LASio.cpp`, `api.cpp`),
  with the changes below.
  - `version` is lasR's minor version, an integer from 0 to 4 (LAS 1.0 to
    1.4), and `pdrf` a point format from 0 to 10. The formats legal for a
    version are 0 and 1 for versions 0 and 1, 0 to 3 for version 2, 0 to 5
    for version 3, and 0 to 10 for version 4. `version` and `pdrf` given
    together must agree, as lasR checks (`api.cpp`).
  - `pdrf` 4, 5, 9 and 10 are refused at plan time: wave packets are not
    kept (DM-4). lasR writes these formats with wave packet fields of 0
    (V54).
  - Without `pdrf`, the format is always chosen among those legal for the
    version, as the first of 0, 1, 2, 3, 6, 7, 8 that fits the attributes of
    the file. With `version` 4, or without `version`, NIR needs 8,
    `Overlap` needs 6 or more, `gpstime` excludes 0 and 2, RGB (any of `R`,
    `G` and `B`, the others written 0: D63, V92) excludes 0, 1 and 6, and
    the format is 6 or more when a source whose points the file receives has
    format 6 or more; a source read only for the buffer counts only when its
    points are written (`keep_buffer`). This is known at plan time (lasR falls
    back to formats 0 to 5, V47). With an explicit `version` below 4, fitting
    considers `gpstime` and RGB only, and with version 0 or 1 the format is 0
    or 1 (lasR fails when the format it infers is not legal for the version,
    V48).
  - Every attribute that the chosen or given format has no field for is then
    dropped with a warning at plan time: `gpstime` in formats 0 and 2; `R`,
    `G`, `B` in formats 0, 1 and 6; `NIR` in formats other than 8;
    `ScannerChannel` and `Overlap` below 6. With version 1, for example, RGB
    is dropped and the format is 1 when `gpstime` is present; with version 2,
    NIR is dropped and the format is 3 when `gpstime` and RGB are present.
  - Without `version`, the version is 1.4 when the format is 6 or more, a
    WKT record is written (IO-26), an extra-bytes record is written (IO-23,
    D64), a record must be written as an extended record, or the file may
    receive more than 2³² − 1 points by the counts of the catalog (D61); else
    1.2. LAS 1.4 R15 defines a WKT CRS for formats 0 to 5 only in LAS 1.4,
    with the WKT bit; PDAL 2.9 reads no CRS from a LAS 1.2 file that holds a
    WKT record, which lasR writes (V59). It defines extra bytes only in LAS
    1.4 too, and PDAL shows none in an older file (V93): with an explicit
    `version` below 4 they are written with a warning. Bytes that no
    descriptor covers are no attribute that a program could show, and alone
    do not change the version.
  - With an explicit `version` below 4, a CRS known as a WKT is written as
    the GeoTIFF keys of the second form of IO-56 when DM-36 finds in the WKT
    a horizontal code that the EPSG table knows (its kind from the table,
    key 4096 for the code of a vertical part, a warning when that part has
    no code: D62); otherwise the run is refused
    at plan time with a message that asks for `version` 4 or for `set_crs`
    with a code. A record that must be an extended record (a WKT record over
    65,535 bytes, or a record that a source holds only as an extended record
    and that the writer does not rebuild, IO-23) is also an error at plan
    time with such a version. lasR fails when the file is opened for a
    record of a source (V48), and writes a WKT longer than 65,535 bytes as a
    variable-length record whose length it cuts to 16 bits (V53).
  - A version below 1.4 counts at most 2³² − 1 points: one more is an error
    when it is written, which asks for `version` 4 (D61, V94).
  - A LAZ file whose points would carry more than 4,096 extra bytes, which
    lasr-rs does not read (D48), is refused at plan time.
  - A merged file takes its attributes from the schema of chunk 0 (IO-27),
    and its format from these rules applied to that schema and to the
    formats of all its sources.
  - Scan angles written to formats 0 to 5 are rounded to the nearest whole
    degree, halves away from zero, as LASlib does (`I8_QUANTIZE`).
  - Whatever the format, chosen or given, every value must fit its field
    when the point is written: a class above 31 in formats 0 to 5 or above
    255 in 6 and more; a return number or a number of returns above 7 in
    formats 0 to 5 or above 15 in 6 and more; a scan angle outside the range
    of the LAS standard, −90 to +90 degrees after rounding in formats 0 to 5
    and −30,000 to +30,000 steps of 0.006 degree in formats 6 to 10 (LAS 1.4
    R15, "Point Data Records": "Scan Angle Rank" of format 0, "Scan Angle" of
    format 6; lasR checks no range, V55); and so on for each field. Such a
    value is an error that names the attribute and the value, and the file
    is not committed (V39). Reading accepts whatever a file holds, so a
    source whose scan angles lie outside that range can be written only
    after a stage edits or removes them. With sources of format 6 or more
    and neither `pdrf` nor `version`, only a value that a stage produced, or
    such a scan angle of a source, can fail (ST-4). This error is the one of
    this section that cannot be found before reading (EN-10).
- **IO-26.** A written file carries one CRS: the one DM-35 and DM-39 selected,
  or the one `set_crs` gave (DM-37). It is written as follows.
  - Formats 6 to 10: a WKT record only, holding the WKT read or the WKT of
    the EPSG table for a code (DM-40). The GeoTIFF key records of a source
    are never copied into such a file. When no WKT is known, DM-38 refuses
    the run before reading.
  - Formats 0 to 5: a CRS that came from the GeoTIFF key records of the
    source and was not replaced is written as those records, copied as they
    are (also when they hold user-defined keys). A CRS that came from a
    WKT, read or given by `set_crs`, is written as a WKT record, which makes
    the file LAS 1.4 (with an explicit `version` below 4, IO-25 writes keys
    or refuses), and the source's key records are not copied, with a
    warning when the source held both (lasR copies them, V52). A CRS known
    only by codes (`set_crs` by code, EPT `srs`) is written as the GeoTIFF
    keys of the second form of IO-56, of the kind the EPSG table gives
    (DM-40); a code of another kind (geocentric) is written as the WKT
    record of the table, in LAS 1.4, and codes whose kind is unknown (an EPT
    `srs` code that the table lacks) are not written, with a warning.
  - No CRS: no record.

  GeoTIFF keys written here have the revision 1.0 in their directory, with a
  vertical key too: LAS 1.4 R15 gives its minor revision as always 0, and
  LAStools' `lasinfo` warns of another, where IO-56 writes 1.1.1 in a GeoTIFF
  file. Key records that a source holds in extended records are written as
  ordinary ones when they fit, as a WKT is. Of several key directories (D155)
  every one is copied, in its order; when one of them does not fit, each stays
  the kind of record that it was.

  The WKT record ends with one NUL, as the LAS standard asks (LAS 1.4 R15,
  "OGC Coordinate System WKT Record": "shall be a null-terminated string"): a
  WKT read from a source is written as DM-35 read it, up to its first NUL,
  followed by one NUL, as lasR does (`crs_wkt_bytes_after_nul`). It is a
  variable-length record when its payload fits in 65,535 bytes, else an
  extended record (a WKT of more than 100,000 bytes, which GDAL does not
  parse, is written whole too, with a warning: PDAL 2.9 does not translate the
  file, and lasR reports no code; it is not parsed here either, D75, so that
  with a `version` below 4 it is refused), which makes the version 1.4
  (IO-25). lasR writes it as a variable-length record, into a LAS 1.2 file
  too, when the source held it in an extended record (`crs_wkt_evlr`). Bit 4
  of the global encoding is set when a WKT record is written into a LAS 1.4
  file, never in an older version (D18; lasR sets it in LAS 1.2 files too,
  V51), and in every file of formats 6 to 8, with or without a CRS, since
  these hold a CRS in no other form (D65, V95). Bit 0, the GPS time type, is
  that of the sources that have GPS times (IO-27), in every version, 1.0 and
  1.1 included (D67), and of the first source when none has; bit 3, synthetic
  return numbers, is kept in LAS 1.2 to 1.4 when all points come from one
  source (D68, V96), as the source has it, whatever a stage did to the return
  numbers: a stage that edits them does not set it, as in lasR, and once
  `ReturnNumber` is removed it means nothing; the others are 0. lasR writes a
  WKT record whenever it has a WKT: the source's, or the WKT 2 that GDAL makes
  from an EPSG code (GeoTIFF keys, `set_crs` by code, EPT `srs`); it writes
  none for user-defined keys or no CRS (V25, V30). It never writes GeoTIFF
  keys of its own, and copies the source's whatever the format, also after
  `set_crs` (V31, V37, V52).
- **IO-27.** Bounds and point counts in a written header are computed from the
  points written. A merged file takes its scale, offset and schema from chunk
  0, the first chunk of the plan, whatever the chunk that writes first, or from
  the first chunk that is read when `stop_if` stops those before it (D225). Every
  chunk of such a run is read in that schema (D195), by the rules of DM-9: a
  built-in attribute that a source stores differently is converted to the field
  of the file with the rounding of IO-25, an extra-bytes attribute only where
  no value can change, and is otherwise an error before anything is written
  (D179, D184, D185), and attributes that chunk 0 lacks are dropped with a
  warning.

  The GPS times of a file are of one encoding, which bit 0 of its global
  encoding names: GPS week time or adjusted standard GPS time. When a file
  keeps `gpstime` and the sources whose points it receives have both, it is
  refused before a point is read, with an error that says how many sources
  have each, names the first of each, and says what to do: leave out those of
  one kind, write one file per source, remove `gpstime`, or correct a header
  that is wrong (`las2las -set_global_encoding_gps_bit 1` sets the bit;
  `-adjusted_to_week`, and `-week_to_adjusted <week>` with the number of the
  week, convert the times too, the first only when the header says adjusted,
  so that a wrong header is corrected before) (D137;
  lasR writes the mix, V97). The encoding of a source is what its header says,
  also when its times are all 0 (D139). For headers that are wrong, the key
  `gps_time_type` of `write_las`, `week` or `adjusted`, states the encoding of
  the times of all its sources instead (D140): bit 0 is the one stated, nothing
  is refused for two encodings, and no time is changed. lasR has no such key. For
  a file without `gpstime` a warning says that it has no effect. A time that a
  stage sets is taken to be of the encoding of the file; when a stage sets that
  of every point, no time of a source is left, sources of both encodings go into
  one file, and the bit is that of the first source, or the one stated. A
  source whose point format has no GPS time has none, whatever its bit says:
  its times read as 0 (DM-9), and the bit is that of the sources that have
  times. Times are not converted: the week that would make a week time
  absolute is in no header, and could come as an option; the other way the
  week would be lost.

  An EPT dataset is of the encoding of its probe tile (IO-38). That a tile is of
  the other is known when the tile is read, and refused then: a chunk fails when
  it gives a file with `gpstime` a point and the reader kept points of such a
  tile for it, core points, or with `keep_buffer` any. It fails in both modes
  alike (EN-40), also when a stage dropped all points of the tile (OQ-235).

### 5.5 LAZ

- **IO-28.** LAZ is decoded and encoded with the `laz` crate, version 0.14 or
  later (earlier versions seek wrongly in files with variable-size chunks,
  which COPC uses).
- **IO-29.** The read units of a LAZ file are its chunks, taken from the chunk
  table. Units are decoded in parallel, each from its own byte range. Several
  small units MAY be grouped into one batch (target: 0.5 to 1 million points);
  batches are formed from the chunk table alone, never from the thread count,
  so that they are the same on every machine (EN-40). A file of at most 16,384
  chunks that hold points has each as a read unit. In one of more, which a table
  of a few kilobytes can count, neighbours are taken together until a unit has
  50,000 points, or a 16,384th of the points of the file when that is more; a
  unit takes no further chunk with which it would be longer than 64 MiB. So a
  file has at most some 16,384 units and one for each 32 MiB. The point count of
  the last chunk is derived from the header. The chunk table is found as LASzip
  finds it (`LASreadPoint::read_chunk_table`): its offset is in the first 8
  bytes of the point data, −1 sending the reader to the last 8 bytes of the
  file; its version is 0, and its chunks start one after the other from the end
  of those 8 bytes. The number of chunks it counts is checked against the point
  data before any entry is decoded: every chunk holds its first point raw, at
  least one record of bytes, a chunk of variable size at least one point, and
  the chunks end before the table. A file with no usable chunk table (an offset
  that is the start of the point data, which LASzip reads as an interrupted
  compressor, or that lies outside the file; another version; a table that lies
  or that the file cuts), or compressed without chunks, is read as one
  sequential unit, one chunk after the other, with a warning, as LASzip reads
  it, also when that of IO-24 has said that the file seems cut short; a file of
  chunks of variable size without a usable table is an error, as in LASzip,
  since only the table gives their counts. The LASzip record must
  list the items LASzip writes for the point format and the record length
  (`LASzip::setup` and `LASzip::check`), with the arithmetic coder, a
  compressor that fits them, and item versions that both LASzip and `laz`
  decode with the code of that version, each shown by a file that LASzip's own
  encoder wrote (`tests/golden/laz`): 1 and 2 of POINT10, GPSTIME11 and RGB12,
  2 of BYTE, 1 of WAVEPACKET13, point by point; 3 and 4 of POINT14, RGB14,
  RGBNIR14, WAVEPACKET14 and BYTE14, in layers. A WAVEPACKET13 of version 2 is
  read too: it is LASzip's version 1 under the label that the encoder of `laz`
  gives it, shown by files of that encoder (`tests/data/laz-crate`), and LASzip
  refuses the label (D47, V76). Otherwise the file is refused when it is
  opened: among others extra bytes (BYTE) of version 1, which `laz` 0.14.0
  decodes with the code of version 2 (D41, V74), and a version 2 of the items
  of formats 6 to 10 (D47, V75). So is a file whose points carry more than
  4,096 extra bytes (D48, V77), the record length less the length of the point
  format, which is the size of the BYTE or BYTE14 item, whether descriptors
  describe the bytes or not. A file that LAStools wrote in its compatibility
  mode (formats 6 to 10 as formats 0 to 5 with extra bytes named `LAS 1.4 ...`)
  is read as the format it has. A chunk is decoded from its own bytes with the
  record decompressors of `laz`, chosen by LAZ item version, not with the
  crate's own parallel functions. `laz` does not verify the point count of a
  chunk; the reader compares the count a layered chunk stores with the one it
  derived, and a chunk decoded whole must end where the table says it ends, as
  LASzip checks when it reaches the next chunk: otherwise the read is an error
  that names the byte. A unit that counts more than 4,096 points per byte of
  its compressed points is refused when the units are listed, and so is a chunk
  that a caller names (D43). It is a sanity check on the count, twice what
  LASzip's models can encode, and not a bound on memory: 90 KB of a valid file
  decode to 1.2 GB of records. Memory is bounded otherwise: records are decoded
  at most 1 MiB, or one record, at a time, so that they grow as the bytes yield
  them and never by a count or a record length of the file; and a chunk decodes
  from its first point, but the records before the range asked for are not
  kept, so that what a read holds follows its range and the bytes of its units.
  The buffer of the records at most doubles as they are decoded, up to what the
  range asks for. A decompressor of `laz` allocates models of about 2.4 KB for
  each extra byte of a record, selected or not, for a layered chunk up to four
  times that, once for each scanner channel it meets: at most about 9 MB for
  formats 0 to 5 and 39 MB for formats 6 to 10, at the 4,096 extra bytes that
  are read (D48). It is made for each chunk that a thread decodes and dropped
  with it, so a process holds that much for each thread that decodes at once;
  and only for a chunk that holds a first point. A unit can be decoded from
  bytes that the caller holds (a COPC node, a cached unit), and gives the points
  that reading it gives.

  A file read as one sequential unit is streamed through a cursor (D44,
  `UnitCursor`), which keeps the decompressor and its place in the bytes from
  one batch to the next. It decodes the unit once, from its first point to the
  last asked for, in batches formed from the count, the records asked for and
  the size of a batch alone (EN-40), with the points, bit for bit, that the file
  gives with its table. Its bytes are fetched once, in ranges of 4 MiB of a
  remote file, at most 16 MiB received or asked for ahead of the points, and of
  1 MiB of a local one. The first range is asked for alone, and each that
  arrives lets two more start, four at most. A range that fails is retried alone
  (IO-9); when it fails for good, what arrived stays, and the cursor can go on
  from there. Waiting for bytes and decoding them are two calls, so that no
  thread of the pool waits (EN-19). A chunk of formats 0 to 5 is decoded as its
  bytes come. The layers of a chunk of formats 6 to 10 lie one after the other
  and are decoded side by side, so that such a chunk is held whole, within the
  bound of EN-42. After an outage each range in flight gives its own error, so
  that a cursor may fail up to four times before it goes on; no point is lost or
  given twice. Measured in a release build on a local tile of 212 MB without its
  table, all its 45 million points of format 6 read in batches of 16,384: the
  process held 9 MB at its peak, and one thread decoded 1.30 million points a
  second, against 1.26 million from the tile with its table, chunk by chunk, on
  a loaded machine. A read of a range that is no cursor starts at the first point
  each time, and holds as little of the bytes.
- **IO-30.** For point formats 6 to 10 the reader decodes only the layers that
  hold the attributes the pipeline uses (EN-11). The mapping is the one of the
  `laz` crate: Z, classification, flags, intensity, scan angle, user data,
  point source, GPS time, RGB, NIR, extra bytes (all or none). X, Y, return
  number, number of returns and scanner channel are always decoded. The
  decoder leaves stale values in the fields it skips, those of the first
  point of the chunk, so an attribute that was not decoded is never
  exposed: decoded records are unpacked only into the columns of the
  selection whose layers were decoded.
- **IO-31.** The writer compresses each piece on its own, in runs of at most
  50,000 points, and of at most 16 MiB of point records unless one record is
  longer, and records the result in a variable-size chunk table. A run says
  which piece it is of and where in it, and a file is finished with the number
  of points that were to be written: a run that is lost, doubled or out of
  place is an error, never a file with fewer points. What a thread holds
  while it compresses a run is its records and the state of the encoder,
  which grows with the extra bytes and the scanner channels: 135 MiB, and 145
  in the measurement of the review, for the most that D48 allows, 4,096 extra
  bytes without a pattern in format 6 with four scanner channels, 22 MiB in
  format 1, where an ordinary run is 1.4 MB of records. Pieces are
  compressed in parallel and written in order (EN-30). A given sequence of
  pieces produces the same bytes whatever the number of threads. lasR, PDAL
  and LAStools' `laszip` read such files in every point format that is
  written, 0 to 3 and 6 to 8, with chunks from 1 to 50,000 points
  (`tests/golden/written`, `tools/reference/run.sh written`), although
  LASlib no longer writes them below format 6 ("adaptive chunking is
  depricated"): the fallback once foreseen, chunks of a fixed size written in
  sequence, is not needed.

### 5.6 COPC, reading

- **IO-32.** A file is treated as COPC when its first variable length record
  is the COPC info record (user `copc`, record 1) placed right after a LAS 1.4
  header, of 375 bytes, and its points are compressed. The reader then
  requires point format 6, 7 or 8. A file that has the record elsewhere is a
  LAZ file like any other: it reads whole, and has no nodes and no depths
  (V117).
- **IO-33.** Opening a remote LAS, LAZ or COPC file reads its first 64 KiB, a
  fixed number (D183). One more request is allowed when the header says the
  records extend further. Extended records, the LAZ chunk table and COPC
  hierarchy pages are fetched when a read needs them, never when the catalog is
  built, unless the WKT record may be an extended record: the file has extended
  records and no variable-length record holds a WKT that gives the CRS
  (DM-35), so that only the extended records can say. They are also listed
  when the file is opened when the extra-bytes descriptors can come only
  from an extended record: the records have extra bytes, no
  variable-length record holds a whole descriptor, and the file has extended
  records (DM-3, D38). Listing them reads their headers, with one request
  for those that lie within 64 KiB of each other, a window short at the end
  of the file being enough when the length of the object is not known, and
  the payloads of those that hold a CRS or extra-bytes descriptors (DM-3);
  a writer reads the others (IO-23). When the first request brought the
  whole file, they are listed from it, with no request. The first read of
  a COPC file loads its whole hierarchy, whatever it asks for, and once in a
  run (IO-34, D83).

  What a header says of lengths and counts is a claim, and so is the length
  that a server gives to an object, or a sparse file to a hole. No read of
  records asks for, or makes, more than these limits, whatever they claim, for a
  local file as for a remote one (EN-42, D134):
  - The header and the variable-length records: the first 4 MiB of the file.
    Only what holds the records that the header counts is read, not what lies
    between them and the points. Records that reach further are an error that
    names the file, since the records of a LAZ file say how to read it.
  - The payloads of the extended records read when they are listed: 1 MiB
    together. One that would pass it is listed and left in the file, with a
    warning, so that the points are not lost for it: without its WKT the file
    has no CRS, not that of its keys, which may be another (DM-35); without
    its descriptors the extra bytes are carried unread (DM-3).
  - The extra-bytes descriptors that are read: the first 5,461, which are
    1 MiB, in the order of DM-3 (D166). This limit and the one before it are
    two, not one for both kinds of records: descriptors of extended records
    are read only when no variable-length record holds one. The records are
    in memory whole; the limit is on what is made of them, an attribute with
    its name, its description and perhaps its descriptor, up to 600 bytes
    each. A descriptor that its record cuts is none and does not count.
  - The extended records listed: the first 1,000. More give a warning that
    says how many the header counts, that what the others hold, a CRS or
    descriptors perhaps, is not known, and that a file written from this one
    lacks them (IO-23); the CRS is then that of the GeoTIFF
    keys, if the file has them. The count is looked at before the first is
    read. Records that lie more than 64 KiB apart cost a request each, so
    that listing them asks for at most 1,000 windows of 64 KiB, held one at a
    time.
  - The chunk table of a LAZ file: 10,000,000 chunks in 64 MiB; a longer one
    cannot be used (IO-29). This limit is as built, not one of D134. Its
    entries take 16 bytes each. When the units are listed for a read of the
    points, entries and units take at most 80 bytes a chunk, 800 MB at the
    limit; a table for which that is more than a unit may take is an error of
    the run, found before any entry is decoded (EN-42). A table that is read
    only to choose between two point counts (IO-24) is counted, its entries kept
    up to 65,536 chunks; one of more than 1 MiB is not read further for that, and
    the 64-bit count is used. That of the probe tile of an EPT dataset is
    expanded when the catalog is built, for its warnings (IO-47): a tile of 66 MB
    made of 2,350,000 chunks takes 216 MB then, in place of 73.

  The bytes of the records exist about twice while a header is read. Measured
  on made-up files, as the most that was allocated for one header:

  - 9 MB with 4 MiB of variable-length records, GeoTIFF key directories among
    them, and 10 or 11 MB when they are 59,900 small directories or 77,600
    empty records, with or without 1 MiB of an extended WKT; and 12 MB with the
    extended WKT that costs the most to parse, or with 1 MiB of extended
    descriptors;
  - 2 MB for 10,000,000 equal chunks, and 1 MB for 1,000 extended records of
    1 MiB each;
  - 9 MB with 21,483 extra-bytes descriptors in variable-length records, of
    which 5,461 are read, in a file whose point records hold a byte for each
    (32 MB before D166); 11 MB with 5,461 of them, 57,000 other records and
    1 MiB of an extended WKT; and 17 MB, the most that was found, with 77,600
    empty records and the WKT that costs the most beside 4,942 extended
    descriptors, 1 MiB together. The catalog keeps 3.5 to 4.6 MB of a file
    with so many descriptors, most of it its schema.

  A catalog that also keeps the list of the records, as `lasr info` asks for,
  takes up to 17 MB for a header of empty records whose names fill their
  fields, 18 MB with 5,461 descriptors besides, and 20 MB, the most, with 1 MiB
  of extended ones, and keeps 8.7 MB of each file for the list. Tests hold these
  figures, but for those of the chunks and of the 1,000 extended records
  (`fuzz/tests/headers.rs`).

  For the reader of the points the catalog keeps the parsed header of a remote
  file, its records among it, when that takes at most 16 KiB beside the schema,
  which it keeps in any case, and drops it otherwise (D74): `Catalog::open` then
  gives the file without a request, and with one when the header was dropped.
  The length of the object, and hashes of its `ETag`, its `Last-Modified` and its
  first 64 KiB, are kept of every remote file, about 70 bytes, so that one that
  was replaced since is an error (IO-1, D219): at the first answer after the
  header, which for a COPC file is that of its hierarchy, and for one request
  more when only the tag or the date tells. Where the header was dropped, the
  one that is read again is itself compared. A file whose server sends neither
  tag nor date is read with the old header when it has the same length, and
  nothing says so. A local file is opened again, which costs no request. An
  ordinary header takes 1 to 3 KB, 6 KB with 25 described extra attributes; a
  catalog of 1,000 copies of a `bcts` tile, whose header takes 2.2 KB, made 7 to
  8 MB more resident in all, and the bound allows 164 MB for 10,000 files. Every
  hostile header above takes 100 KB to 6 MB and is not kept.

  The process holds more than is allocated: the memory allocator of the system
  keeps what was freed, in pieces that small blocks still use hold back. What
  counts is therefore the memory resident as the program runs (D175). Measured
  with 64 such files read over HTTP from this machine, answers delayed by
  50 ms, in a release build on Linux with glibc and 36 processors, 6 or 8 runs
  each, in MB; "at once" with 64 requests from the start, "adapting" with the
  limit of IO-6, "list" at once with the list of the records kept, and the
  whole of `lasr info`, which adapts too:

  | Header | At once | Adapting | List | `lasr info` |
  |---|---|---|---|---|
  | 77,600 empty records, a long WKT | 583 to 814 | 432 to 470 | 904 to 1,007 | 1,337 to 1,383 |
  | 5,461 descriptors, 57,000 records, a long WKT | 917 to 1,018 | 731 to 774 | 1,419 to 1,555 | 1,789 to 1,815 |
  | 77,600 empty records, the costly WKT, 4,942 extended descriptors | 806 to 941 | 537 to 560 | 1,288 to 1,377 | 1,471 to 1,539 |
  | The same, names filling their fields | 894 to 1,018 | 566 to 646 | 1,444 to 1,564 | 1,961 to 2,005 |
  | 77,600 such records, 5,461 extended descriptors | 878 to 971 | 556 to 570 | 1,533 to 1,624 | 1,987 to 2,006 |
  | 21,483 descriptors | 939 to 1,072 | 766 to 782 | 871 to 1,043 | 764 to 810 |
  | The same before D166 | 2,339 to 2,444 | | 2,332 to 2,480 | |

  A review measured up to 1,184 MB at once on the same machine: the figures
  depend on the load. With `MALLOC_MMAP_THRESHOLD_=131072` in the environment
  glibc gives freed blocks of 128 KiB and more back to the system, and 64
  headers of empty records and a long WKT take 440 to 540 MB, near what is
  allocated. `crates/lasr-io/tests/header_memory.rs` sets it, since the figures
  then hardly depend on chance, and holds those 64 to 690 MB: it finds what the
  program holds too long, and does not say what `lasr` takes. Allocated at once
  for 64 are 435 to 543 MB for these, 590 to 680 MB for the second header of
  the table, and with the list up to 1.2 GB.

  The CRS of a file keeps the first of each kind of GeoTIFF key record, 200 kB
  at most. The key directories after the first are compared with it one at a
  time and not kept (DM-35), which left these figures as they were; the bytes of
  values compared are at most 4 times those of the key records of the file, a
  directory that repeats the one before not being compared again, and a file
  made to need more is told as one whose directories disagree.
- **IO-34.** The read units are the octree nodes. A node is selected when its
  cube touches the region asked for (a closed test) and its depth is at most
  the depth limit. Each node is one LAZ chunk with its own point count, decoded
  from memory. Ownership is still tested for every point (DM-21). For this test
  the cube of a COPC node is taken larger than the info record and the key make
  it, so that a query loses no point: as large as its points can lie once they
  are read (D85). A writer chooses the node of a point before it rounds the
  point to the scale of the file, which can carry it over the edge of the cube,
  and reading rounds it once more when the scale or offset of the chunk differs
  (DM-14, DM-23): the cube grows along each axis by one stored step of the
  file, by half a step of the chunk's scale when the points are rounded into
  it, and by the rounding of `f64`. The half step is a margin, since the region
  is tested on the coordinates of the file (DM-23, D136): it selects some nodes
  more than needed. The cube is without end on the sides that are
  sides of the root cube, since a point beyond that cube (DM-24) is put in the
  nearest node. lasR and PDAL test the bare cube (V114). The nodes are
  therefore asked for with the selection that will read them, and one that
  moves the points farther is refused. The region is a rectangle or a disc, and
  a disc is not its bounding box. The nodes come in the order of the file, as
  lasR reads them.

  The whole hierarchy is loaded and checked before the first node is given
  (D83), as lasR does: a key names a node of the octree, at most 31 deep; a
  page lists only its own node and nodes below it, and points only to pages of
  nodes strictly below its own, so that pages form no cycle; the pages take at
  most 256 MiB, 8,388,608 entries; no node with points and no page is listed
  twice; the bytes of nodes and pages lie between the start of the point data
  and the end of the file, and none belongs to two of them; a node counts at
  most 4,096 points per byte (D43); and the nodes count together as many points
  as the header. A node whose parent is not listed is read (V113). A chunk must
  hold the count of its node and end where the node ends (IO-29). A hierarchy
  that fails a check, or an info record that is short or gives no cube and no
  page, is an error that names the byte, of a kind of its own, for every query
  of the file (V115): the planner then reads a local file as the LAZ file it
  is, every point tested, with a warning, and refuses a depth limit on it, as
  lasR does; a remote file is an error that names the damage, so that nobody
  downloads a whole file unasked (D84). A hierarchy whose pages take more than
  the 256 MiB may be sound: it is an error that says it is too large, of
  another kind, and the file is treated in the same way (D87). At that size
  loading it took 7.9 s and about 1.2 GB beside the file at its peak (one run
  in the review, an optimised build with debug checks). The raw pages are given
  back once they are parsed (IO-11). A point decoded outside the
  cube of its node, as taken above, shows that the hierarchy does not say where
  the points are: it is an error when the query left out nodes by their cubes,
  since it may have missed points, and a warning when it left none out, with a
  region or without (V116, D86). This is asked of all the queries of a file in a
  run, in whatever order they and the reads come: once a node is known to hold
  such a point, a query that leaves nodes out is that error, though it reads
  other nodes or none; and once a query left nodes out, a node found so is one,
  whichever query it is read for, since the answer given before may be short.
  From then on every query of the file and every node still to be read is that
  error, those with nothing wrong too. It ends the run, for a local file as for
  a remote one, and never leaves a node out as a missing unit (EN-44, D161): it
  is of a kind of its own (`Error::CopcPlaces`), apart from the damage above, for
  which a local file is read as the LAZ file it is. A node read with a selection
  that moves the points farther than the one it was selected for is refused with
  the same kind, as a tile of an EPT dataset is.

  What these checks cannot see is a cube in the info record that is not the
  cube of the nodes. It makes a query miss the points of the nodes that it
  leaves out, and it shows only when a node that is decoded holds points
  outside its cube, or by a warning: when the box of the header reaches beyond
  the cube by more than a stored step along X or Y, or when a node, which holds
  points, lies beside that box and on no side of the root cube, where it could
  hold points beyond the cube. Neither is an error, since the box may be the
  one that is wrong, and since the points of a writer whose cube was too small
  are found, being in the nearest nodes. Of 2,000 small rectangles on the file
  of five depths, 265 were short in silence with the cube moved by 5 m, 116
  with its half size 4 m less, and 148 with it 32 m more; lasR and PDAL miss
  them too. A warning tells of the first (10 nodes of 149 lie beside the box)
  and the last (82), and none of a move by 1 m, for which 50 rectangles were
  short. Nor can points two steps and more outside their node be seen by a
  query that does not decode it: a region asked before any node has shown the
  fault is answered short in silence when its own nodes are sound, and only a
  node decoded later, if one is, makes it an error.
- **IO-35.** The depth limit comes from the reader option `-depth N` (lasR).
  With no limit all depths are read. The nodes at the limit are read, those of
  hierarchy pages reached through −1 included, COPC's and EPT's (lasR skips
  those of EPT, V33, `reader_ept_depth`).
- **IO-36.** The hierarchy gives the number of points and the compressed size
  of every selected node before any point is read. The planner uses these for
  its estimates (EN-13). It is read by the first query of a file, as metadata
  (IO-11), 32 bytes for each node of the file, the pages of one depth together,
  and kept for the run; the plan and the counters show what it cost.

  With `--allow-missing` a page other than the root page that cannot be read is
  a missing unit of IO-17, and the nodes below its node are left out. When the
  error is of the run and not of the page (IO-17), the query fails
  with it and nothing of the hierarchy is kept, so that no later query is
  answered without the pages. What is missing is settled when the hierarchy is
  loaded, for the whole run: each page is asked for once, with its retries, and
  one that could be read later stays missing, so that every chunk is answered
  from the same nodes. A query that allows no missing page is then an error on
  that file. Pages that one request was to bring are missing together. Every
  check of IO-34 is made but the last: the points cannot be added up to those of
  the header, so that a node which a page that was read leaves out cannot be
  told from those of the missing pages. The report gives the pages as IO-17
  says, and the number of points of the header that no page read lists, which is
  theirs together. A node that is absent or may not be read, or whose bytes do
  not decode to the points it counts, is a missing unit too, reported with its
  key and count; one whose error is of the run (IO-17) ends it. A fault of
  the hierarchy is not, nor is a point outside its node, which ends the run once
  a query left nodes out (IO-34): which points are missing cannot be told, so
  neither is ever skipped, whatever is allowed.

### 5.7 EPT, reading

- **IO-37.** An EPT source is the URL or path of an `ept.json` file. A run
  reads one EPT source, as in lasR. Version 1 reads datasets whose `dataType`
  is `laszip` and whose `hierarchyType` is `json`; other values are refused
  with a clear message (V120). A `hierarchyType` that is absent is taken for
  `json`: a page that is not JSON is refused when it is read. The `bounds` must
  be a cube, to a millionth of the side, or the dataset is refused (D94, V126):
  the cubes of the nodes follow from them. A member that is used but not needed
  (`boundsConforming`, `points`, those of `srs`) and whose value has no meaning
  is passed over with a warning: `boundsConforming` wholly outside `bounds`,
  for one, and a code of `srs` whose authority is not EPSG, or not given, when
  there is no WKT (D27). Of members of one name the last counts, as in
  lasR. No message quotes the file but for a short plain value.
- **IO-38.** The schema, the point format, the scale and offset of an EPT
  source, and the records passed through to its outputs (IO-23), are taken
  from the header of one probe tile, read when the catalog is built; the CRS
  follows DM-35. The probe tile is the tile with the lowest key, ordered by
  depth then x, y, z, among those that hold points and can be opened
  (D21). A tile that is not there or is no readable file is passed over; a
  failure that may pass (IO-9, once the retries are spent), and any other that
  IO-17 says ends the run, an answer of a server that is no tile at all among
  them (D163), is an error, with or without `--allow-missing`, so that the
  probe tile, and with it the scale and the schema of the outputs,
  does not depend on how a server fared (D93). The search stops after 16 tiles
  in a row that do not serve, and opening the dataset fails with the cause of
  the first (D108, V139). When no tile serves and pages were left out, the
  error says how many, and why the first was. Since the first tile that serves
  ends the search, these are the first 16 tiles in the order above that the
  hierarchy counts points in. A tile that opens and holds no point is one of
  them; a tile listed in two pages is one; pages do not count among them. A
  page of a lower key than the first tile is read on the way, one after the
  other, and is a unit as any other (IO-17). They have limits of their own
  (D157): once 1,000 pages were read, the root page included, or 16 were left
  out, which `--allow-missing` alone does, the search asks for no other page.
  When it needs one, opening the dataset fails, whatever may be missing, with
  an error that names the limit and says that the dataset may be sound. It is
  then not known to be empty (IO-44). A page left out is not one read; a tile
  that the pages before list is still tried; an error of the run (IO-17) ends
  the search at once and leaves out nothing; and what queries read later has
  only the limit of IO-39. The error is one of the dataset, as when 16 tiles do
  not serve, and not of the run: another source can still be read. The tile's
  bytes stay cached (IO-12). The `schema` of `ept.json` is not used: its names
  vary between datasets and it omits the LAS flags, which is why lasR does the
  same. lasR probes the first tile with points in the key order of the
  hierarchy pages, breadth first (V60).
- **IO-39.** Every key of a loaded hierarchy file is a node. The reader does not
  assume that the parent of a node, or the root tile, exists. A count of 0 is
  skipped. A count of −1 points to another hierarchy file, loaded only when a
  query reaches it, or the whole hierarchy is checked; the files of one depth
  are fetched concurrently. The cube of a node follows from `bounds` and its
  key. Every member of a page must have a meaning: a page that is not a JSON
  object, or in which a name is not a key `D-X-Y-Z` of the octree, in plain
  digits and at most 31 deep, a value is neither a whole number from 0 nor −1
  (read from its digits, so that a number near one is not taken for it), or a
  key comes twice, cannot be read (IO-17, D91, V122, V123); one that a server
  sent and that does not even begin as an object, or that names no node at all,
  ends the run (D165, D171). Nor can a page be read that lists a node which is
  neither its own nor below it in the octree: a query that does not reach the
  page's node does not read the page, and would miss that node without a word.
  The hierarchy of a local dataset is read and checked whole before the first
  query (D133). Of a remote one, such a page is found out only by a query that
  reads it: one that does not reach it gives the points it finds, and nothing
  tells of the page. Once every page is known, whatever the queries that read
  them, and none was left out, the points of the nodes are counted against
  `points` of `ept.json`: a difference is a warning and no error, since that
  count can be out of date. And so is a page other than the root that does not
  count the points of its own node, being silent about it or saying −1, since
  the page that leads to it left the count to it; the root page need not list
  the root. Pages thus lead to deeper nodes only, and a query takes at most 32
  rounds of requests for them. Each page is read once, whatever points to it;
  and a node listed in several pages is one node, with the largest of its
  counts (V121). The pages of a dataset may list 8,388,608 nodes together,
  those without points and those that lead to a page included, as a COPC file
  may have (D87, D147). The page that passes it is refused before it is kept,
  and with it the dataset, by an error that says that it is too large and may
  be sound; it is no missing unit, whatever is allowed, and ends the run
  (EN-44, D159). From then on every query of the dataset gives that error, on
  every thread, also one that needs only pages read before. One query at a time
  reads the hierarchy, so that none answers while another finds it too large;
  the nodes given by queries that ended before can still be read. A page that
  cannot be read does not count, in whatever order the pages arrive. What a
  hierarchy takes depends on the size of its pages. Measured before the text of
  a page was given back once it was parsed (IO-11), as the figures that follow:
  in nine pages, eight of
  them of a million nodes each, one of that size took 5.4 s and 1.3 GB at the
  peak when local, of which 0.3 GB stay, and read over HTTP from the same
  machine 7.4 s and 1.3 GB, of which 0.4 GB stay with its text, which no longer
  stays. In pages of one
  node each, which count twice, 4.2 million fill it: the hierarchy alone then
  took 1.2 GB at the peak, of which 0.7 GB stay. Over HTTP a million such pages
  took 1.0 GB, of which 0.8 GB stay, and with 1,000 characters in the query
  string of the location 2.0 GB, of which 1.8 GB stay: most of it was what the
  scheduler kept for each page by its URL, and is no longer kept. All these were
  measured (release builds, one or two runs each). Neither the maximum of nodes
  nor the 1,000 pages of D157 bounds the text of remote pages, each of which may
  have 32 MiB (IO-40), white space included: the opening of a dataset of 60 such
  pages, each with one node, kept 1,971 MB (run twice), where it now keeps none
  of it. What arrives at once is not bounded (IO-14). Pages are asked for 4,096
  at a time.
- **IO-40.** The read units are the tiles `ept-data/D-X-Y-Z.laz`. A tile is a
  complete LAZ file, fetched whole in one request. Its header gives its own
  scale and offset; points are converted to those of the dataset when the two
  differ (IO-38; lasR does not, V124), which are the source's in DM-16, and from
  them to those of the chunk (DM-14). The nodes selected for a region must
  include every node that holds a point which lies in the region: the region is
  tested on the points in the numbers of the dataset (DM-16, DM-23, D136), and
  rounding may have moved a point out of the cube of its node. So nodes are
  selected by their cubes in X and Y, edges included, the cubes grown by half a
  step of the scale of the dataset, since a writer that finds the node of a
  point before it rounds the coordinates may leave the point that far outside
  its cube (D92), and by half a step of the scale the points of a tile are read
  into, since reading may move it on by as much (D131). That scale is the
  dataset's too, which makes a full step of it. A caller that reads the points
  straight into another scale, and tests the region on them so, says which when
  it selects the nodes; nothing more is needed for the scale of a chunk into
  which points are converted after the test. The cubes are without
  end on the sides of the root cube, beyond which a point is in the nearest
  node. The rule has two exceptions. Where a tile has a coarser scale than the
  probe tile and its writer rounds so, a point at the edge of a region can still
  be missed, since the scale of a tile is not known before it is read. And a
  tile that does not hold the points of its node is not seen by a query that
  leaves it out. What can be seen is looked for in every tile that is read
  (D132): a point farther outside its cube than half a step of the scale of its
  own tile and half a step of the scale it is read into, or than nodes are
  chosen for, is an error when the query left out nodes by their cubes, with or
  without `--allow-missing`, since points of its region may be missing, and a
  warning when it left none out. This is asked of all the queries of a dataset
  in a run, in whatever order they and the reads come: once a tile is known to
  hold such a point, a query that leaves nodes out is that error, though it
  reads other tiles or none; and once a query left nodes out, a tile found so is
  one, whichever query it is read for, since the answer given before may be
  short. Between what nodes are chosen for and what the coarser scale of its
  tile explains, it is a warning, which says that points at the edge of a region
  may be missed (D146). It comes only when a tile that is read shows it: a query
  can be short without it, when the tile that holds the point is one left out.
  Nodes selected for one scale are not read into one that moves the points
  farther. A tile whose points do not have the attributes of the probe tile, by
  name, also that in the file (D125), order, storage, and, but for the
  coordinates, scale, is refused as a unit that cannot be read (D90, V125). Of
  opaque bytes the type, the scale and the offset that their descriptors give
  are compared, and whether there is a descriptor (DM-9, D185).
  An `ept.json`, a page and a tile are each read whole and once, so that the rule
  of IO-1 for a replaced object finds only a tile that the cache of IO-12
  dropped and that is another when it is fetched again, for no request more. Of
  a dataset that is replaced while a run reads it nothing tells but what is
  checked here and in IO-39: the points, the attributes and the places of its
  tiles.
  A tile gives the points it holds; a warning says
  when the hierarchy counts others, and one when its GPS times are of the
  other type than the probe tile's, which are read as they are. The reader
  holds, for each tile a caller works on, its bytes, those of the chunks being
  decoded once more, and the points asked for. The tiles of a remote dataset
  that are asked for together are all handed to the scheduler; those that
  arrived wait within the bounds of IO-14, and so do those that a caller works
  on, until it drops them. The hierarchy takes 32 bytes a node, the text of its
  pages being given back (IO-11), and up to four times what it keeps while it is
  read and listed: 122 MB at the peak for a local dataset of 1,049,089 nodes, of
  which 32 MB stay (measured in the review). So that a server that sends without
  end does not fill the memory (EN-42), a file longer than 16 MiB for an
  `ept.json`, 32 MiB for a page or 64 MiB for a tile is not read, whatever its
  answer announces (IO-15, V138, D109); that of a tile is a setting
  (`max_tile_bytes`), for local datasets too, which the error names.
- **IO-41.** The locations of hierarchy files and tiles are derived from the
  location of `ept.json`, and those of the files of a virtual point cloud
  from the location of the `.vpc` file and its hrefs (IO-46), by one rule
  for local paths, URLs and S3 keys alike. A full URL, an `s3://` location or
  a `/vsi…/` location is itself. Any other reference is resolved against the
  base as RFC 3986 section 5.2 resolves it, dot segments removed: from the
  root of the host, of the bucket or of the file system when it starts with
  `/` (for a local path, any absolute path is itself), so that the hrefs of a
  remote `.vpc` never name a file of the machine, else from the
  directory of the base. In a local path a `..` is kept and left to the file
  system, as lasR leaves it: the parent of a directory reached through a link
  is that of its target. A directory on the way that does not exist makes the
  file one that does not exist, where lasR drops `nosuch/..` and reads it. A
  URL keeps the query string of its base when the
  reference, being neither a full URL nor `//host`, brings none (IO-3); a
  reference with a query string replaces it, never added to it. The location
  is the one given, also when a redirect answered it (D105). Names are
  derived from the path, without the query string.
- **IO-42.** The declared bounds of the source are `boundsConforming` when
  present, else `bounds`; its point count is `points`, not known when
  `ept.json` does not say (D95). The hierarchy gives
  point counts but no byte sizes; bytes are estimated from the points and the
  bytes per point of the tiles decoded so far at the same octree depth, or at
  the nearest depth decoded, the shallower of two that are equally near. On
  the phase 0 benchmark the bytes per point
  fall from 17 at the root to 6 at the two deepest levels, which hold 84 % of
  the points: one figure for all depths would be two to three times too high
  at the start of a run.

### 5.8 Catalog and VPC

- **IO-43.** The inputs of a run are: files and directories (the `.las` and
  `.laz` files of a directory, not recursive); or one `ept.json`; or one
  `.vpc` file. Mixing these kinds is an error, as in lasR. Catalog order is
  the order given; the files of a directory are taken in byte order of their
  names (lasR takes the order of the operating system, V19); a VPC keeps the
  order of its features. An `ept.json` in a directory is passed over, as in
  lasR; when the directory holds no other input, the error names it and says
  that it is to be given itself. What an input is follows from the extension of
  its name, in any case (V103); a `.lax` file is passed over, as in lasR, and any
  other file is an error. Any of them may be remote (V108), but what a remote
  directory holds cannot be listed. A remote file is told by the end of its
  path as it is written, whatever its query string and nothing decoded, and
  any other remote input is an error that says so, that a directory cannot be
  listed, and asks for its files or a `.vpc`. The
  kinds are checked before any header is read.
  One file reached twice, whatever its names, is an error that gives both
  (D73; lasR reads it twice or more, V106), also before any header is read. A
  local file is what the file system says is one: the same device and file
  number on Unix, where hard links are one file; the same path once its links
  are followed on Windows. A remote file is its location, query string
  included. The files of a VPC are compared in the same way, without opening
  them. Inputs that hold no file, or none with points, are an error, as in
  lasR.
- **IO-44.** A source with zero points is left out of the catalog with a
  warning, as in lasR; so is a feature of a VPC whose `pc:count` is 0, once
  the header of its file says so too (D72, V100): when the header counts
  points, the count, the box and the vertical bounds are the header's, with a
  warning. A source that cannot be read fails the run before any point is
  read, and the message names it; so does one with points whose horizontal
  bounds, in the header of a file or in the `proj:bbox` of a VPC, are not
  finite or have a minimum above their maximum (D71, V104). The file system
  is asked whether the local files of a VPC are there and are regular files
  when the catalog is built (V105); one that is there and cannot be read is
  found when it is opened (IO-47), and so is a remote one. An EPT dataset
  is empty when every page of its hierarchy was read, none lists a point, and
  `points` is 0 or absent; when `points` says otherwise it is an error. One
  whose search for the probe tile leaves out a page or meets a limit of pages,
  as with more than 1,000 pages and no tile, is refused and not left out as
  empty (IO-38, D157). A `points` of 0 beside tiles with points is passed over
  with a warning, and the count is not known (D151).
- **IO-45.** The headers of remote sources are read in parallel through the
  I/O scheduler, with the requests of IO-33, counted as metadata (IO-13):
  - Up to as many threads as the ceiling of IO-6 take the files in catalog
    order, each opening one after the other, so that a file that needs a
    second request keeps no other waiting, and the scheduler alone decides how
    many requests are in flight. They wait for the network and are not threads
    of the computation pool (EN-19). Local headers are read on the calling
    thread, unless there are remote ones beside them.
  - The catalog, its warnings and the error it stops with do not depend on the
    number of threads nor on the order of the answers. The error is that of
    the first file at fault in catalog order, given as soon as every file
    before it was read, since one of them could fail too: no file after it is
    started once it is known, and none is waited for. The reads of later files
    are given up at that moment, also while a file before is still read:
    requests that are queued are never sent, and those in flight end by
    themselves without a retry, or as 5.2 says when the run is cancelled, as its
    first error does (EN-43); what they bring is dropped (IO-11). Cancelling the
    run ends the reading at once, and so does a panic of the scheduler: the
    error is then that of the run (EN-43, D130), not one of a file that cannot
    be read.
    So what reads through the same sources after the error waits for the
    requests in flight at most: of 200 files of which all but the first never
    answered, with timeouts of 2 s, the next file read through the same sources
    came within 2.1 s, where it took 103 s while the queued requests kept their
    places (`docs/benchmarks.md`).
  - `lasr info` goes on past a file that cannot be read (CL-4). It opens every
    file of a VPC as the catalog is built, in one pass and with the same
    requests; the files after one at fault are read as any other, and only an
    error that ends the command ends the reading, as said above.
  - `lasr info` gives up a server that fails for file after file (D168); a run
    ends with the first such failure (D149). A file counts for this when its
    request still fails after all its retries (IO-9), whatever the reason,
    since that says nothing of the file (D186, D187); what is not retried is an
    answer, and ends the row. By the kinds of failure of IO-9 and IO-17, none
    of which stops the command, as only an error does that says that the run
    has ended (CL-4):
    - No answer: it counts. The name of the server was not resolved, no
      connection was opened, by a proxy neither, or the time ended or the
      connection was lost before the headers of an answer were complete. It
      counts too when TLS is not agreed on, a certificate that is not trusted
      among the reasons, or a proxy refuses the tunnel, though neither is
      retried: no server answered.
    - An answer that is not finished: it counts. Its body stops, comes slower
      than the least rate (IO-8) or is cut, that of a refusal of S3 too, or the
      connection is lost within it. A refusal of another server says what it
      says, whatever comes of its body.
    - A server that is overloaded or failing: it counts. The status is 408,
      429, 500, 502, 503 or 504, or S3 gives a code that is retried.
    - An empty answer in place of what is never empty (D176) would count; it is
      met only by the units of an EPT dataset, not by a file of `lasr info`.
    - The object is not there (404, 410), is refused (403) or is too long, or
      S3 refuses the access of the run: it ends the row.
    - Any other failure, none of which is retried, ends the row: another
      status, such as 400, 401, a 403 for a signed link or a 416 within the
      file, also when it ends a run (IO-17); an answer that is no HTTP or
      breaks the rules of IO-15; a redirect that cannot be followed; a length
      that changed (IO-1); a panic in the request.
    - What arrives whole and is no LAS or LAZ file, a sign-in page for example
      (D172), or is damaged: it ends the row.
    - That this machine has no file descriptor left for a connection says
      nothing of the server, and ends the row, though it is retried. A file
      that is refused before anything is asked for, such as one of a directory
      bucket of S3, is not counted at all.
  - A redirect that is followed is no answer: what counts is what comes of the
    server it leads to, for the server that the location names (D170). So a
    redirect alone frees none of the files that wait, and the failures count
    together, whatever their kinds, redirected or not. When the server that a
    redirect leads to is named by other sources too, those are counted apart,
    from their own requests alone. A server is the scheme, the host and the
    port of the URL, and on S3 the bucket (D181): each bucket of an endpoint
    that is down costs its own 3 files. The message of a file that was not
    asked for names its server, says for the 3 in a row whether it did not
    answer, did not finish its answer or was overloaded or failing, or each of
    these that happened, and says when a server that it redirects to was one
    that failed.
  - Files in a row are files of one server in catalog order, whatever stands
    between them. After 3 that failed this way the others of the server are not
    asked for, unless one of its files was read: then it is never given up. The
    VPC that lists them is no such file, though the server gave it (D180). As
    long as a server has given no file, one of its files is asked for only when
    it would be if they were read one after the other: the first 3 at once, and
    each later one as soon as one of the 3 before it is known not to have
    failed this way. So which files are asked for, and all that is printed,
    does not depend on the order of the answers, nor on how many requests are
    in flight. The files of other servers are read meanwhile, and once one file
    was read, all the others of its server are asked for at once.
  - A server that answers for every file and gives none is thus asked for about
    3 files at a time. Measured on 2026-12-23 for 1,000 files, against answers
    after 50 ms: 17 s when each is a 404 or no LAS file, where 64 at a time
    took 4 to 6 s; the good files of a server take no longer than before. One
    that answers 503 to every file is given up after 7.4 s, with the default
    settings, whatever their number. A server that answers for one file and
    then no more, of 200, took 13.5 s with the times divided by 30, about 7
    minutes, where asking for all at once took 394 s, about 3.3 hours. One that
    sends headers and a little of each body and then nothing is given up after
    the same 7 minutes, and one that cuts each body after 7.5 s, whatever the
    number of files. One that answers for a file now and then, never failing
    for 3 in a row, is not given up, whatever the time.
  - The question of D180 does not arise for an `ept.json`: it is the only
    input, and a VPC does not list one (D152).
  - Measured on 2026-12-23 against a server that takes connections and never
    answers: 399 s, 6.7 minutes, for 1,000 files, with the default settings. With
    the times of IO-8 and IO-9 divided by 30, 16 files and 1,000 took the same
    6.7 to 6.8 minutes, where 16 took 28 before. Asked for at once, 3 files still
    take twice as long as 1, since the limit of IO-6 falls to one request at a
    time.
  - What is held is the bytes of the headers being read, at most the ceiling
    of them, and what the catalog keeps of each (IO-47): 25 MB more resident
    for 4,000 files that sent 262 MB.
  - A LAS, LAZ or COPC file whose records lie in the first 64 KiB costs one
    request, whatever its size, and a `.lax` file beside it none, since it is
    not looked for (IO-48). It costs a second one when the variable-length
    records reach further; when only an extended record beyond the first
    64 KiB can hold the WKT or the extra-bytes descriptors; and when the two
    point counts of a LAZ file disagree, for its chunk table (IO-24). A remote
    `.vpc` costs one, read whole, and one for each file it says too little of
    to be planned: without `proj:bbox`, without `pc:count`, or with a count of
    0 (D72). A file without a CRS, an index or vertical bounds in the VPC costs
    nothing when the catalog is built: DM-39 compares the CRS that are known.
    The others cost their one when they are filled (IO-47).
  - An EPT dataset costs three requests when its first tile serves:
    `ept.json`, the root page and that tile; and one more for each page and
    each tile tried before the tile that serves, 16 tiles at most (IO-38). They
    are made one after the other. What they brought is not asked for again:
    the run reads the dataset that the catalog opened.
- **IO-46.** A `.vpc` file (virtual point cloud, a STAC item collection) is
  read as a catalog without opening the files it lists. It supplies bounds,
  point count, CRS and whether the file is indexed. STAC versions 1.x are
  accepted and a malformed `datetime` is ignored. Version 1.0.0 and 2.0.0 of
  the pointcloud extension are both read: lasR's `write_vpc` declares the
  second since v0.23 (lasR issue 336). `pc:count` is read as an unsigned
  64-bit number, as lasR reads it since v0.23 (a 32-bit integer before). It is
  read from its digits, exactly: a whole number up to 2^64 − 1 is the same
  number written as `113`, `113.0` or `1.13e2`, and a negative one, one beyond
  that range or one with a fraction, however small, is an error.
  - A property that is absent or `null` is not supplied; one that is there
    with a value of another type is an error, which gives the number of the
    feature and quotes nothing of the file, whose hrefs may be signed (IO-4).
  - Of members of one name in a JSON object the last counts, as in lasR.
  - The file is the `href` of the asset named `data`, else of the first asset by
    name whose roles hold `data`, else of the only asset (V101), resolved as
    IO-41 says. Beside a VPC on this machine or on S3 it is a location of IO-2
    or a path, not a URI: `%20` is three characters of a name, and a `file://`
    URL is refused as IO-2 refuses it. In the name of an object of S3, relative
    or a full S3 location, a `#` is part of the key, and a `?` is an error: it
    may start a signature pasted by mistake, so that the message names the `?`,
    shows nothing of what follows it, and says to list a signed URL as an
    `https` URL or to rename the object (D153). An `@` in it may end a password,
    and so may a `%40`: of a relative name with either the message shows nothing
    but the bucket of the VPC, and a full location is shown as IO-4 says,
    without what stands before the last `@`, and not at all when it holds a
    `%40` or, without an `@`, does not start with the name of a bucket. A name
    in which a `://` stands before any `?` is refused beside every VPC, as IO-2
    refuses such a location. Beside a VPC read over HTTP, and in a full `http`
    or `https` URL anywhere, it is a URL into which writers put names as they
    are, lasR's `write_vpc` and PDAL's `wrench` among them: a space, a character
    beyond ASCII, one that no path of a URL holds, brackets among them, a `%`
    that starts no code and a `#` are percent-encoded, so that `tile#1.las` asks
    for the file of that name and not for `tile`, and in a relative one an `@`
    too; `%20` is a space, and a `?` starts a query string (D107). In a full URL
    only what follows the host is a name: user information is sent as it is
    written, and an IPv6 address keeps its brackets.
  - An S3 location, in any spelling, is refused in a VPC read over HTTP or
    HTTPS, redirected or not, before any file is asked for (D106): it would
    be requested with the credentials of the user. An `https` URL of S3
    needs no such rule, since it is requested without any.
  - An `ept.json` (D152), an `href` longer than 8,192 bytes and one that holds
    a control character, those of the direction of text included, are refused.
  - The bounds are `proj:bbox`, of 4 or 6 numbers, checked as IO-44 says; the
    `bbox` of the feature, in WGS 84, is not used. The box of a feature that
    counts 0 points is not looked at.
  - The CRS is `proj:wkt2` when it holds more than whitespace before its
    first NUL, whatever the codes say and even when it cannot be parsed, as
    in lasR and as DM-35 keeps a WKT record, with a warning when it cannot
    (OQ-50); else `proj:epsg`; else `proj:code` when its authority is EPSG
    (D70); a code of 0 or 32767 is none; else it is not supplied, and is the
    file's. A code that is neither the code of the WKT, nor that of its
    horizontal part, nor a compound code of that part, or for a WKT without
    code a code of another kind, gives a warning, and so do two codes that
    differ. `proj:projjson` is not read, nor is a `proj:code` that is not
    `EPSG:` and one whole number: the code of another authority, the
    `EPSG:26917+5703` in which PROJ writes a horizontal and a vertical code,
    any other text or value. It is no error, unlike a value without meaning in
    the other properties: a warning says so when no other form is there, and
    the CRS is then the file's.
  - A `proj:wkt2` longer than the longest WKT that is parsed (D75) is kept as
    text and not parsed, with the warning that a LAS file gives, which names
    the feature: the CRS has its text and no code, kind or unit.
  - What a VPC costs in memory is bounded by its size (EN-42), and by the
    length of the path of its directory, which each local source holds once:
    what is not read is never stored, a WKT is parsed only up to the length
    above, features that declare one CRS share it, and warnings are bounded
    (IO-47).
- **IO-47.** For every source the catalog records: location, kind, bounds,
  point count as a 64-bit number, schema, scale and offset, CRS, and which
  spatial index is available (none, LAX, COPC, EPT). Fields a VPC does not
  supply, including the vertical bounds when absent, are filled when the
  source is first opened; a stage that needs them at plan time makes the
  planner open the headers first. Without `proj:bbox` or `pc:count` a source
  cannot be planned, so its file is opened when the catalog is built (lasR
  does so for `proj:bbox`). What the VPC supplies stands once the file is
  opened, but for the index, which is what is found, and a warning says when
  the file contradicts it:
  - its point count is another;
  - an edge of its box, Z included when the VPC gives it, is more than about
    a centimetre away: 0.01 of a linear unit, 1e-7 of a degree for a
    geographic CRS, or without CRS for coordinates within ±360 and ±90. lasR
    writes `proj:bbox` with 3 decimals whatever the unit, which moves an edge
    of a geographic tile by up to 55 m (V107). The box of the VPC stands then
    too, for the chunks of a run as for the box of the catalog (D190);
  - its CRS cannot be the one declared: the horizontal codes differ, or, when
    one is missing, the kinds or the linear units; the vertical codes differ;
    or one has a vertical code and the other no vertical part, which lasR's
    `write_vpc` drops for a file of GeoTIFF keys. A vertical part without a
    code contradicts nothing: PDAL writes an "unknown" one for a file that has
    none.

  Everything is known of an EPT dataset when the catalog is built: the bounds
  and the count of IO-42, the CRS of DM-35, and the point format, scale, offset,
  schema and records of its probe tile (IO-38). A count that `ept.json` does not
  give is not known (D95), nor is then that of the catalog. The catalog keeps
  the dataset open, its probe tile in memory, and gives its warnings among its
  own: those of `ept.json`, of the pages read and of the probe tile, its
  extended records and chunk table included, once the catalog is built, and
  those of the other tiles as they are read.

  A `.lax` file counts as an index when it is a regular file that starts as
  one does. A catalog gives at most 4 warnings of a kind over all its sources,
  in the order they arise, and counts the others; that count and the warning
  of DM-39 are final only when no more source is filled.

### 5.9 Partial reads of plain files

A chunk often needs only part of a plain LAS or LAZ file: the buffer strip of
a neighbour, or the area of a query.

- **IO-48.** When a `.lax` file lies beside a local file, the reader uses it
  to select the point intervals to decode. The LAX reader is a port of the
  index code vendored in lasR (`lasindex`, `lasquadtree`, `lasinterval`,
  Apache-2.0). A remote source is not probed for a `.lax` file, and no setting
  asks for it (D183). Indexes embedded in a LAZ file are not used.
  - The index is asked for a rectangle or a circle, its edge included, the
    two kinds lasR asks for. The intervals it gives are those of the cells
    the region touches, joined when at most 999 records lie between them, as
    in LASlib. They hold every point of the region and others, which are
    dropped by their position (DM-23), as the file gives it (D136).
  - The cells are taken larger than DM-23 needs since D136, which is a margin:
    when the points are read into another scale or offset, on each side along X
    and Y, by how far reading moves a point: half a step of the scale read
    into, and the rounding of `f64`; nothing when the coordinates keep the
    scale and offset of the file. Offsets a whole number of steps apart
    leave the stored integers exact but round the coordinate differently:
    with a scale of 0.01, X is 99.99999999999977 from an offset of 1244.1
    and 100 from 15844.41, on the other side of a cell line. The intervals
    are therefore asked for with the selection that reads them, and reading
    them with one that moves the points farther is an error (V87).
  - The cells on the outer edges of the tree hold the points beyond them,
    those outside a stale header box, and are selected for a region there
    (V28, V85).
  - An index is used only when it is well formed and fits its file: it lists
    no cell twice and none with a cell above it, its intervals hold every
    record that the file counts and no other, its cells count each record
    once, and its tree is a square that covers the box of the header, within
    the rounding of its 32-bit edges. No edge is beyond half the largest
    32-bit number, where the middle of a cell could be infinite. It is a
    regular file, no longer than 64 bytes and 32 for each point, a cell and an
    interval in the wider form. Any other index is not used, with a warning
    that says why, and the file is read as one without index (IO-49) (D55,
    V86).
  - Of a LAZ file whose neighbouring chunks are read together (IO-29) the units
    that hold a record of an interval are decoded, whole, and checked against
    the index as below, by each region for itself. The boxes of IO-49 leave out
    none of them, so that whether a wrong index is found does not depend on the
    order of the chunks.
  - The first and the last record of each interval of a cell are points of
    that cell. When records are read through an index, those among them that
    do not lie in their cell, by more than one stored unit of the file and
    what reading into another scale moved them, make the read an error that
    names the record: the index was made for the same number of points in
    the same box but elsewhere or in another order. The error ends the run
    and says to delete the index or to write it again (D191).
  - Damage inside the file can still go unseen and lose points: the format
    has no checksum, and a cell whose number changed is not looked at by the
    regions it no longer meets. Of the single bits of three indexes
    (`Topography`, `Megaplot`, `MixedConifer`: 40,448, 4,928 and 9,152 bits),
    112, 120 and 138, flipped, lose points without a word in at least one of
    144 regions, a 12 by 12 grid of the box, 55, 102 and 90 of them in the
    number of a cell; finer regions show more. A file that was cut is always
    refused.
  - The intervals of a LAZ file are cut at its chunks and grouped: each chunk
    that holds a candidate is fetched whole and decoded once, from its first
    point to its last candidate, and the others are not touched. A read holds
    the bytes of one chunk, about 2.1 times the size of its candidates, as
    records and then as columns, and the decoder, 1.5 to 2.5 MB (measured by
    the reviewer of P1-10). The points before and between the candidates of a
    chunk are decoded too: for the 71 regions of
    `tests/golden/lax` the `bcts` tiles decode 2.0 to 2.2 times their
    candidates (3.1 to 3.8 times when each interval was read on its own).
    An interval of an uncompressed file is cut every million records, and
    only the bytes of the candidates are read. The reads depend on the file
    and the region alone, and any number of threads take them.
  - A file read as one sequential unit (IO-29) is one read for a query: it is
    fetched and decoded once from its first point to its last candidate. The
    cursor of IO-29 gives the candidates in batches, holds one of them, and
    checks each against the index before it gives it. The index spares it the
    points after the last candidate and the columns of the others, little: over
    the same regions the `bcts` tiles, if they had no chunk table, would decode
    80 to 87 % of their points. Each query costs such a pass.
- **IO-49.** Otherwise the file is decoded and filtered by position. While doing
  so the reader records the bounding box of each LAZ chunk and keeps it for the
  run, so later reads of the same file decode only the chunks that touch the
  region. The boxes are in the coordinates of the file (DM-16), so that they
  serve chunks of any scale. An uncompressed file is read in pieces of 1,000,000
  records, whose boxes are kept in the same way (OQ-178), and so are those of
  chunks that are read together (IO-29). LAZ stores X and Y of the point formats
  6 to 10 apart, and they take 40 to 47 % of the time of all attributes, 67 to
  71 % of that of X, Y, Z and the classification. So where the chunks that a
  piece of an unknown box is decoded for take less than 0.4 of the area of the
  file, a job looks at X and Y first, and leaves the piece when they show no
  point for its chunk. A look spared nothing when its chunk needs the piece, or
  another one for which it is decoded. Once the looks at a file that spared
  nothing outnumber the others by four, a job looks at every eighth piece alone,
  until one is spared again. The points, the strays (DM-24) and the errors
  (EN-43) are the same with and without a look. Of the formats 0 to 5, whose
  records are coded in one piece, a piece of an unknown box is decoded whole.
- **IO-50.** When several query chunks read the same plain file, the file is
  decoded once and its points are routed to those chunks. The same holds for
  every unit that chunks of a grid, of queries or of a split share, an octree node
  or tile too: the first chunk that comes to it decodes it, and picks the points
  of the others with its own. What waits for the others is bounded, by 256 MiB or
  an eighth of the budget, and reserved (EN-23): beyond it the points of the
  chunks that come last go, and the unit is decoded again. No chunk waits for a
  later one that may itself wait. Chunks by file with a buffer share in the same
  way: a file decodes its own pieces and gives its neighbours their strips
  (OQ-9, OQ-192).
- **IO-51.** The engine never writes index files next to the inputs unless
  the pipeline contains `write_lax` (section 12, V4).

A file is decoded once per run even with buffers as long as the edge strips of
the running chunks fit what waits (IO-50) and its neighbours are of one window
of the plan: 4,096 chunks, 128 sources (OQ-9).

A cache of the edge strips of every decoded file, with which each file would be
decoded once per run even with buffers, saves little (OQ-9).

### 5.10 Writing point clouds

- **IO-52.** `write_las` writes LAS or LAZ according to the extension, `.las` or
  `.laz` in any case; an output with another is refused with the pipeline
  (V226, D204), and `a.copc.las` is written as `a.las`, as in lasR. With a
  plain output name all chunks go to one file, in chunk order (EN-38). With a
  name that contains `*` or a tag (EN-34) each chunk gets its own file.
- **IO-53.** Points flagged `buffered` are never written unless `keep_buffer`
  is true. This holds for every kind of source and chunk (section 12, V2).
- **IO-54.** COPC writing (`write_las` with a `.copc.laz` name, lasR's
  `write_copc`) is delivered in phase 5. Its requirements are in 5.13.

### 5.11 GeoTIFF

- **IO-55.** Rasters are written as tiled GeoTIFF: 32-bit float samples,
  512 × 512 tiles, Deflate compression with the floating-point predictor (level
  6, D279), each band in tiles of its own, one band after the other (D275).
  The directory comes first and the tiles in order after it, so that an output
  must seek, once, at its end. The file is a BigTIFF when its tiles would pass
  4 GiB if none of them compressed, which the grid and the bands tell before a
  cell is known: from 3,724 tiles, all bands together, some 976 million cells.
  Band names and the no-data value are written the way GDAL writes them (tags
  42112 and 42113); a character of a name that XML cannot hold becomes a space.
  Georeferencing is written as pixel scale and tie point tags. The cells of a
  tile beyond the last row or column are no-data. A raster of more than
  2,147,483,647 columns, rows or tiles, which GDAL does not read, or of more
  than 65,535 bands is an error with the plan.
- **IO-56.** The CRS is written in the first of these forms that applies:
  1. the GeoTIFF key records of the source, copied as they are, when the CRS
     came from LAS GeoTIFF keys and was not replaced, but for three things
     (D277, D278). `GTRasterTypeGeoKey` (1025) is written as 1 where it is
     something else: with 2 GDAL moves the raster by half a cell. The revision
     of the keys, 1.0 in LAS files, is written as 1.1 when key 4096 holds an
     EPSG code, for GDAL to show the vertical CRS; not for the codes of GeoTIFF
     1.0 (5101 to 5106, 5109 to 5112 and 5171, such as 5103 for NAVD88), which
     GDAL knows in keys of revision 1.0 alone. And records that are not whole
     are not copied, since GDAL then ignores every key: a directory that
     declares more keys than it holds or whose version is not 1, a value in the
     directory whose count is not 1, a value beyond its record or, for a text,
     beyond the first NUL of the record, a record that was not read. Nor are
     keys copied whose codes DM-36 finds and GDAL would not: with a
     `GTModelTypeGeoKey` (1024) of another kind of CRS, a key 4096 whose code
     EPSG gives to a CRS that is not vertical, or a key that is there twice with
     two values. The next forms are for them;
  2. GeoKeys holding the EPSG codes, when the horizontal code and its kind are
     known, from a WKT (DM-36) or from the EPSG table (DM-40): key 3072 for a
     projected CRS or 2048 for a geographic one, and key 4096 for the vertical
     part of a compound CRS, in which case the key directory is written at
     revision 1.1.1 (1.1.0 for those codes of GeoTIFF 1.0). The codes of the
     parts of a compound WKT that D29 takes from the table are written so too
     (D31; GDAL writes user-defined keys for lasR, V65);
  3. no keys, a warning, and the WKT in a file `<name>.tif.aux.xml` beside the
     raster, in the form GDAL reads, when a WKT is known (read, or from the
     EPSG table) that can be parsed and has at most 100,000 bytes, the most that
     GDAL reads: with another, GDAL does not open the raster, or does not give
     its CRS, for a program that asks for exceptions;
  4. nothing, with a warning.

  A source without CRS, or whose WKT is blank, gives no warning. When the
  vertical part of a compound CRS alone has no code, or one that EPSG gives to
  another kind of CRS, the second form holds the horizontal part, with a
  warning. GDAL 3.8 shows the vertical part of the
  first two forms without being asked, but that of a code of GeoTIFF 1.0 only
  with `GTIFF_REPORT_COMPD_CS=YES`.

  When a raster or a VRT is replaced, what GDAL takes for its parts by their
  names is removed once the new file is there: `<name>.aux.xml`, unless the new
  raster has its own, the overviews `<name>.ovr` and the mask `<name>.msk`
  (D276). A file that the run reads is never removed.
- **IO-57.** A merged raster is assembled in a store of fixed geometry: in
  memory when small, else a scratch file beside the output. Chunks and
  batches merge their cells into it as they complete, with the rule of DM-32,
  which does not depend on order, so that no chunk waits for an earlier one.
  Where one value of several stays, the store keeps for a cell the chunk that
  wrote it, 4 bytes more in the tiles that more than one chunk wrote. It
  holds the tiles that have a value, each band apart, in memory up to a limit,
  and moves those that were not used for longest to the scratch file and back.
  The limit is 256 MiB for a raster, and a quarter of the memory budget for all
  those of a run, but no less than 2 MiB for each (D267); a raster that needs
  no more has no scratch file. A scratch file that cannot be written or read
  ends the run, for chunks may be in the raster in part. What a chunk that fails
  has merged is not taken back, so a run with `--keep-going` merges a chunk only
  when nothing of it can fail any more (D269). When all chunks are done, one pass
  compresses the tiles in parallel and writes them in tile order, so a raster
  is the same file whatever the number of threads. Tiles that hold only
  no-data are omitted (GDAL reads them as no-data).
- **IO-58.** An output name ending in `.vrt` makes one GeoTIFF per chunk named
  `<chunk>_<stem>.tif` and a VRT file that lists them in chunk order and carries
  the CRS, as in lasR. Where two of these files overlap, the later one shows, as
  in lasR. The VRT lists the file of every chunk; when chunks have no point,
  lasR lists the files of the first chunks instead (V34, `rasterize_vrt_empty`).
  A cell shows the last file that has a value there. The files are named by
  their path from the directory of the VRT, after `./`, so that GDAL takes no
  name for something else; one with `<VRTDataset` in it, which GDAL reads as the
  text of a VRT wherever it stands, is an error. Its CRS is the WKT that is
  known, when form 3 of IO-56 would write it, else the EPSG codes
  (`EPSG:3005+5713`); the codes also when the one given with a WKT is another
  than that of the WKT (DM-37), as in the keys of the files. A vertical code
  that GDAL does not know would cost it the whole CRS: one of GeoTIFF 1.0 is
  named by its code of today (5703 for 5103), and with any other the horizontal
  code stands alone, with a warning. The codes known are those of PROJ 9.4, the
  database of the reference image. A CRS of user-defined keys is left out, with
  a warning. Files whose grids are not whole cells apart, and a VRT of more than
  2,147,483,647 columns or rows, are errors.

  The extension may be in capitals. A run has one VRT, so that its name can hold
  no tag (EN-34), as in lasR. The files lie beside the name that the user gave.
  When that name is a link, the VRT is written where the link leads (EN-36), and
  names its files from there, which is where GDAL looks for them (run on GDAL
  3.8.4). What of this is wrong is found before the run (EN-10).

  The VRT and its files are one output: all of them are claimed (EN-35), and they
  get their names together when the run ends, the files in the order of the
  chunks and the VRT last (D328). A run that fails or is stopped before leaves
  none of them, and an older VRT with its own files. An older VRT of the same name
  may list the files that are replaced, so it is taken away before the first of
  them is, under a temporary name beside it (EN-37), and removed at the end. No
  VRT ever shows old and new files together, or names a file that is not there.
  What the renames can leave:
  - a process that is killed among them leaves new files, older ones that were
    not replaced yet, and no VRT; the older VRT is then a `.part` file. Where no
    file was there to be replaced, the older VRT has its name until the new one
    takes it;
  - a file that cannot get its name ends the run with an error, which says how
    many of the files are new. The files after it, and the VRT, are not written.
    The older VRT is put back when no file was replaced, and else removed, as the
    error says too.

  An older file that the new VRT does not list, as of a chunk that is no more,
  stays: nothing says whose it is. What lies beside the VRT and its files goes as
  IO-56 says.

  A chunk that failed in a run that keeps going has no file, and the VRT lists
  those of the others: it shows no data there, may be smaller for it, and a
  warning says so (OQ-318). It lists none for a chunk that was stopped before the
  stage (EN-47), nor for one whose core region is empty (EN-46). Without any file
  there is no VRT, and an earlier one stays, with a warning unless all chunks
  were stopped; so it is too when no query meets a source.

- **IO-59.** `load_raster` reads the one band that is asked for, counted from 1,
  from GeoTIFF files, and only the window that a chunk needs (D295). What is
  read:

  - strips and tiles; the bands of a cell side by side or each band by itself;
    both byte orders; classic TIFF and BigTIFF;
  - uncompressed cells, Deflate (compressions 8 and 32946), LZW and ZSTD (lasR's
    own rasters are ZSTD), with the predictors 1 (none), 2 (differences) and 3
    (floating point);
  - the sample types that GDAL writes for real numbers: integers of 8, 16, 32
    and 64 bits with and without a sign, floating-point numbers of 32 and 64,
    one type for all bands. A cell becomes the nearest `f32`.

  A tile or strip of zero bytes, or one that is not in the file, reads as
  no-data (V337). The no-data tag may hold a number or `nan`, also as old C
  libraries of Windows write it (`1.#QNAN`, `-1.#IND`, `-1.#INF`); an empty one
  says nothing. Cells of that value become no-data; when it is close to the
  largest or lowest `f32`, as programs write that with fewer digits than it has
  (`-3.402823e+38`), so do the cells that GDAL's mask of no data takes for it:
  in `f32` all from some 1e32 on with its sign, in `f64` those within some 5e-7
  of it, relatively. NaN in a file with another no-data value stays NaN
  (OQ-297). The cells lie where the pixel scale and the tie point say, or the
  matrix (tag 34264), as GDAL takes them; the pixel-is-point convention (key
  1025) is honoured. The cells need not be square (D258). The CRS is that of the
  GeoTIFF keys. Only the first image of a file is read: the others are overviews
  and masks. Masks, scales and offsets of a band, and files beside the raster
  (`.msk`, world files) are not looked at (V338), but for one.

  The CRS of a raster that has no GeoTIFF key is taken from the file
  `<name>.tif.aux.xml` beside it (D316), where IO-56 puts one that keys cannot
  hold: the WKT in the element `SRS` of `PAMDataset`, also after GDAL has added
  its statistics, and nothing else of the file. A file without that element, or
  of another kind, is like none. One that is damaged, that cannot be read, whose
  WKT cannot be parsed, or that is longer than 1 MiB and holds no CRS in the
  first, gives a warning; the raster is read without a CRS. Of a remote raster
  without keys nothing more is asked than the raster itself: a warning says that
  a file beside it was not looked for.

  Refused, with a message that names what is not read: any other compression,
  such as JPEG, PackBits, LERC or the LZW of before TIFF 6; samples of other
  widths, such as 1, 12 or 24 bits or floating-point numbers of 16, and complex
  ones; bands of different types; YCbCr colours; bits in reversed order
  (FillOrder 2); a raster that is rotated or sheared, whose rows run north or
  columns west, that is placed by ground control points, or that does not say
  where it lies; a band that the file does not have; and any other format.

  No length that a file gives is believed. A directory has at most 65,535 tags,
  the GeoTIFF keys at most 65,535 values of each kind, the text of the no-data
  value at most 256 bytes. The tables of the strips and tiles stay in the file,
  and 4,096 entries are held at a time. A strip or tile that is not compressed
  and would be longer than 2^63 bytes is refused. A compressed strip or tile is
  read when its cells fit in the largest unit that the memory budget allows
  (EN-42), when the bytes in the file can unpack to as many at all, and when
  they are no more than twice as many and 64 KiB; it unpacks to the bytes of its
  cells and never more. A ZSTD frame that says that its copies reach farther
  back than its strip or tile is long (GDAL writes 128 MiB at the highest level)
  gets no more memory for that. A strip or tile that is not compressed is read
  in pieces of 1 MiB, however long it is. Of a remote file, the strips, tiles
  and pieces that a window needs are asked for together, up to 16 MiB at a time,
  so that IO-10 merges them and asks for the others side by side. Strips and
  tiles that were unpacked can be kept for the reads that follow, by all threads
  together, up to a number of bytes that the caller gives and counts in the
  memory of the run; none are without it. One that several threads want at once
  is unpacked once, an error of it being that of all who wait, and the ones not
  used for longest go first. Chunks lie side by side, and a strip runs through
  all of them: kept with the strips that a row of chunks meets, each is unpacked
  once, and else once for every chunk. Damage is an error that names the file
  and the strip or tile.

- **IO-60.** `write_cog` (phase 5) writes a Cloud Optimized GeoTIFF with
  overviews and the resampling methods of lasR.

lasR writes ZSTD at level 9. Deflate is the default here because writing it
needs no native code (section 12, V5).

### 5.12 Vector output

- **IO-61.** Vector outputs are GeoJSON (phase 4) and FlatGeobuf (phase 5),
  chosen by the extension `.geojson` or `.fgb`. Any other extension, including
  `.gpkg` and `.shp`, is an error that lists the supported ones.
- **IO-62.** A GeoJSON file carries the CRS in the legacy `crs` member, in the
  forms GDAL writes: `urn:ogc:def:crs:EPSG::<code>`; for a compound CRS
  `urn:ogc:def:crs,crs:EPSG::<h>,crs:EPSG::<v>`; for EPSG 4326
  `urn:ogc:def:crs:OGC:1.3:CRS84`. Without a code the member is left out,
  with a warning.

### 5.13 COPC, writing (phase 5)

- **IO-63.** The writer is a port of the experimental writer of lasR at the
  second reference commit of this document (`COPCwriter`, `COPCspill`,
  `COPChierarchy`), which includes the fixes for order dependence (lasR pull
  requests 342 and 344).
- **IO-64.** Keys of `write_las` for COPC, as on that branch: `density` (64,
  128, 256 or 512, which lasR's builder always writes; 128 when absent, the
  default of the branch's experimental writer, while its default writer and
  lasR `v0.23` take 256 (proposed, OQ-21); the sampling grid of an octant
  has a side of twice that, capped by the square root of the points per
  chunk),
  `max_depth`, `max_extra_depth` (default 1),
  `max_points_per_chunk` (default 100,000) and `bbox` (six numbers that
  replace the box of the octree). The key `experimental_writer` is accepted
  and ignored: there is one writer.
- **IO-65.** The output is valid COPC 1.0: PDAL and the `copc-reader` crate
  each read back every point, the assertions listed in the plan hold, and
  `copcverify` passes in the optional interoperability job.
- **IO-66.** The writer's memory is part of the budget of the run (EN-22,
  EN-23). It
  has a floor: the octants of depths 0 to 2 are never spilled. Points beyond
  the budget spill to a file beside the output; the disk needed is about the
  uncompressed size of the points.
- **IO-67.** The level of detail does not depend on the order of the input.
  For the same points in file order, sorted by GPS time, and shuffled, each
  with a tight budget: the cumulative point count per depth agrees within
  1 %, and the coefficient of variation of the points per 10 m cell, per
  depth, within 0.01. The same input order gives the same bytes.
- **IO-68.** The box of the octree and its depth are fixed from exact values
  whenever the points to write are known before writing starts. Otherwise the
  writer spools the points to its spill first and fixes them at the end of
  the input. A `bbox` that does not contain every point fails the run.
- **IO-69.** Rules kept from the branch: formats 0 to 5 are promoted to 6, 7
  or 8; an empty output is a root node with zero points; the 32-bit limits of
  a hierarchy entry are checked; hierarchy pages hold at most 4,096 entries;
  nodes under 100 points are merged into their parent; points of a node are
  sorted by GPS time, channel and return; a failed run leaves no output and
  no spill file.

## 6. Engine

### 6.1 Pipeline model

A pipeline is an ordered list of stages. A stage has a kind (`algoname`), an
identifier (`uid`), parameters, an optional point filter, an optional output,
and optional connections to earlier stages by identifier.

- **EN-1.** A pipeline has exactly one reader, before any stage that needs
  points. A connection must name an earlier stage whose product has the kind
  the stage expects. Violations are reported before anything is read, with the
  names of both stages (ST-10).
- **EN-2.** A stage without `uid` gets a generated one, `stage-<n>` with the
  place `n` that messages give (EN-8), followed by underscores when another
  stage was given that name: the same document always has the same
  identifiers (lasR's builders draw them at random). Several stages may have
  the same `uid`, as those that lasR's builders write for a stage object used
  twice (`summarise_twice`): each runs, and returns its own result. A
  connection to a `uid` that several stages have is an error (D111).
- **EN-3.** The library exposes typed constructors for stages that mirror
  lasR's `api.h`: one function for each constructor of a supported stage,
  with its name, its arguments and its checks. JSON is one way to build a
  pipeline, not the only one, and both ways give equal pipelines: the files,
  the options and the stages with their identifiers are compared, not the place
  of the first stage in a document (a generated identifier holds that place,
  EN-2). A pipeline
  without reader is an error in both (lasR's builder adds one).

### 6.2 JSON format

- **EN-4.** The engine reads the JSON document lasR writes: an object with
  `processing` and `pipeline`, the latter an array of stages. Every stage
  lasR writes carries `algoname`, `uid`, `output` and `filter`; `filter` is
  an array of strings or a string, and `""`, `[]` and `[""]` mean no
  condition (lasR's builders write `[""]` for a stage made without a
  condition). Appendix B lists the other keys of every stage and the shapes
  of the values. A key that is absent takes the default of lasR's
  `set_parameters`, which is not always the default of the R function; a
  stage without `uid`, `output` or `filter` is accepted. The hand-written
  pipelines of `tests/corpus/handwritten` pin these defaults. Top-level keys
  other than `processing` and `pipeline` are ignored, as lasR ignores them
  (the hand-written pipelines carry `_comment`).
- **EN-5.** The stage `build_catalog`, when present, is the first element of
  `pipeline` and is the authority for `files`, `buffer`, `chunk`,
  `noprocess` and `independent_files`. When it is absent, the engine builds
  it from `processing.files` and `processing.buffer`, as lasR does.
  `processing.independent_files`, when present, overrides the stage's.
- **EN-6.** `processing` keys:

| Key | Meaning |
|---|---|
| `ncores`, `strategy` | Mapped to a thread count: `sequential` gives 1; `concurrent-points` (the default) and `concurrent-files` give `ncores[0]`; `nested` gives `ncores[0] × ncores[1]`. The result is capped by the number of available threads. Without `ncores`, one thread (lasR takes half the threads of the current OpenMP team, which is 1 there). 0 is every thread available, as in lasR, whose OpenMP takes it so (`ncores` 0 runs the chunks on 4 threads with 4 CPUs; `processing_ncores_zero`), but as the second number of `nested`, where it adds none; a number under 0 is an error where the strategy uses it (D116): lasR fails on it ("libgomp: Out of memory") when it starts threads with it, and runs when it does not (`concurrent-points` with stages that use one thread, the second number of `nested`). When the number of threads available cannot be told, 0 gives one thread, with a warning, and another number is kept. lasR's builders write `[n, 0]`, or `[n1, n2]` with `nested`. A command-line thread count takes precedence |
| `files`, `buffer` | Used only when the pipeline has no `build_catalog` stage. lasR's builders always write `build_catalog`, and never `files` here |
| `chunk` | The `chunk` of `build_catalog`, written again by lasR's builders. Read only to refuse `independent_files` with a `chunk` |
| `independent_files` | Each file is processed alone: no buffer, no neighbours. Requires `buffer` 0 and `chunk` 0 |
| `progress`, `verbose` | As in lasR; `progress` defaults to true |
| `progress_file`, `log_file`, `profile_file` | As in lasR: a percentage, a log, per-stage timings |

- **EN-7.** Keys of `build_catalog`: `files`; `buffer`, the buffer asked by
  the user; `chunk`, the size of by-grid chunks, 0 for none; `noprocess`, one
  boolean per source; `independent_files`; `type`, which must be `files`
  when present; lasR's builders never write it.
- **EN-8.** A stage that is not supported makes the run fail before reading,
  with a message that names the stage and says whether it is planned
  (section 8). The message starts with the place and the name of the stage,
  `stage 3, 'triangulate'`, the place counted from 1 among the elements of
  `pipeline`, and goes on, by the phase of the stage in section 8:
  - a phase of the plan: "is not supported yet: it is planned for phase 3 of
    lasr-rs", or for `write_lax` "is not supported: it is optional in phase
    5 of lasr-rs". What of the stage is meant is said when it is not all of
    it: "with `connect`" for `rasterize`, "to a `.copc.laz` file" for
    `write_las`;
  - deferred: "is not supported: it is deferred to a later version", with the
    reason;
  - not planned: "is not supported and not planned", with the reason; also for
    a `build_catalog` whose `type` is that of an R object;
  - a name that lasR does not have either: "is not a stage of lasR".

  A message on a pipeline is one line of at most 400 characters, whatever the
  document holds. It quotes at most 60 characters of a name, a filter or a
  metric, and the first and last 160 of an error about a location; characters
  that act on a terminal are escaped (CL-2), and the escapes count.

  An unknown key of a supported stage produces a warning, and so does an
  unknown key of `processing`; an unknown top-level key is ignored (EN-4). A
  known key that has no effect where it is produces a warning too: an `output`
  on a stage that writes none (V144); in `processing`, `files` beside a
  `build_catalog`, `buffer` and `chunk` when the `build_catalog` gives other
  values, and `chunk` without one (EN-5). The warnings on one document are
  bounded, those left out counted. A `filter` that holds a condition, on a
  stage that uses none, is an error: the stage would change points that the
  filter was meant to leave (D112).
- **EN-50.** Documents are also written by hand, and by other programs than
  lasR's builders. What of them is read, beyond the shapes of appendix B:
  - a list of one element may be given as the element alone, and `null` as a
    list is an empty list, as lasR reads both (`get_vector` in `Stage.h`;
    R writes a vector of one element so); but `names`, `keep` and
    `noprocess` must be arrays, as in lasR, and `null` for these, for
    `filter` and for any key that is no list is an error, as in lasR. An
    empty `noprocess` is a list of the wrong length, not an absent one;
  - an integer may be written `4.0`; a number with a fraction, or one beyond
    the range of the key, is an error where an integer is asked for, and so
    is a boolean where a number is (V140);
  - `processing` may be absent or `null`, every option then having its
    default, as in lasR;
  - of keys of one name in an object the last counts, and a byte-order mark
    before the document is passed over, as in lasR; any other text beside
    the document is an error (V140).

  A value of another shape, or one that has no meaning, is an error that
  names the stage and the key, says what the key must hold, and quotes the
  value only when it is a word such as a `condition`: a location may hold a
  signature (IO-4). The values without meaning are:
  - of the options: a `buffer` or a `chunk` under 0, an `ncores` under 0 or
    missing for `nested`, an unknown `strategy`;
  - of a reader: lists of queries that are empty, or `null`, or differ in
    length (D113), those of one kind beside a valid query of the other
    included; a radius that is not above 0, a rectangle whose minimum is
    above its maximum;
  - of a `set_crs`: neither a code nor a WKT (D114), or a code under 0, also
    beside a WKT;
  - of the other stages: a `zwbin`, an `iwbin` or a `res` that is not above 0;
    an empty `method`; a `default_value` that 32 bits do not hold; an unknown
    `data_type`; an empty name of an attribute to add or to edit; a `scale` of
    0; several of `name`, `names` and `keep`, or `names` for
    `keep_attributes`; a `stop_if` whose box has a minimum above its maximum,
    or whose `index` does not fit in 32 bits with a sign; a `version` that is
    not from 0 to 4, a `pdrf` that is not from 0 to 10, or the two together
    against IO-25; a `write_las` without `output`.

  V140 to V143 say what lasR does with them (D113, D114, D116).
  Drawflow documents are refused by name (1.2).
- **EN-9.** The result of a run is a JSON array with one element per stage
  that returns something, in pipeline order, as `Engine::to_json` builds it,
  and nothing else (failed chunks are listed in the run report, EN-44).
  An element is an object with one key, which is lasR's internal name of the
  stage, not its `algoname`. Stages that share a `uid` have each their
  element (D111). A stage that wrote no file returns nothing, and
  has no element, as in lasR (run in the reference image: a `write_las` whose
  reader keeps no point). The text is laid out as in the golden files: keys in
  byte order, two spaces for each level, a line end after the last bracket.
  Shapes for the stages of phases 2 and 3:

| Stage | Key | Value |
|---|---|---|
| `summarise` | `summary` | The object of 8.1 |
| `write_las` | `write_las` | Array of the files written, in chunk order |
| `rasterize` | `rasterize` | Array of the files written, in chunk order; for a `.vrt` output, the VRT path alone. Every chunk's file is listed (EN-46), except those of chunks stopped before the stage (EN-47); lasR lists wrong names when chunks have no point (V34) |
| others of phase 2 | none | Nothing is returned |
| `focal`, `pit_fill`, `spikefree` | `focal`, `pit_fill`, `spikefree` | As of `rasterize` |
| `load_matrix` | no object | The matrix itself, an array of four rows of four numbers, as in lasR (D303) |
| others of phase 3 | none | Nothing is returned |

  Shapes of later stages are fixed when their phase is detailed; the keys are
  lasR's (`csf`, `edit`, `voxel_sampling`, `load_matrix`, and so on).

### 6.3 Planning

Before reading any point the planner decides what to read and how.

- **EN-10.** Output names are expanded and checked (6.7), parameters and
  connections are validated, and the catalog is built. Every error that can be
  found without reading points is reported here, but for two that would take
  requests of a remote source: that a chunk has too many points (DM-12), and
  that a remote COPC file has a damaged hierarchy, which is an error with
  `-depth` and without (IO-34). They are reported when the units of the chunk
  are listed. What a local source says is known here: a local COPC file is
  opened for `-depth`, and the hierarchy of a local EPT dataset is read (D133),
  so that a damaged page is refused. So is that the voxels or cells of a stage
  are too fine (FX-17) for every place in the box that a source declares; when
  they are for some of its points alone, only the run finds it. Whether a file
  can be written where an output goes, on a full disk or in a directory without
  the permission, is not looked at here: only a write shows it, and `lasr plan`
  makes none. When a run starts, and before it reads, a file is made in the
  directory of every output, and is gone at once: this finds the directory, not
  the disk that fills later.
- **EN-11.** Attribute pruning. Each stage declares the attributes it reads,
  writes, adds and removes. A backward pass over the pipeline derives the
  attributes that must be decoded: a stage that writes an attribute under a
  filter also reads it; an attribute removed before any use is not decoded;
  a point cloud writer needs every attribute alive at its position. An attribute
  that a stage writes is read even when its values are not used, since the stage
  needs the column. Of buffer points the values that only a `write_las` without
  `keep_buffer` reads are not used (D193).
- **EN-12.** Chunks are made as in 4.4. In addition, in loaded mode, a
  by-file chunk on an octree source, or a rectangle query on one, whose
  estimated point count exceeds the split target is cut along the octree:
  starting from the whole, a cell (in XY) whose estimate exceeds the target
  is replaced by its four children, down to a depth limit. The cells, clipped
  to the core region they come from, become chunks named `<name>_<index>`,
  numbered from north to south and then from west to east by their
  north-west corner, with the ownership of DM-21. They take the place of the
  chunk they come from in the order of chunks and share its index (OQ-144). Only
  a line of the octree strictly inside the core region cuts it. A rectangle that
  owns points of more than one source, by their declared boxes, stays whole
  (OQ-143). The run fails when it would have more than 1,000,000 such chunks
  (EN-42, OQ-141). The split target is a
  number of points, a setting with a fixed default (8 million, OQ-7): it does
  not depend on the machine, so the same pipeline gives the same chunks
  everywhere. Nothing is split:
  - in streaming mode, where memory does not depend on the chunk, but for the
    cells of a raster that a run with `--keep-going` gathers (D269);
  - when a stage writes one file per chunk, returns one value per chunk
    (`summarise` with metrics), or uses `stop_if`, whose `chunk_id_below`
    tests the index of the chunk and whose `outside_bbox` tests its box,
    both of which a split would change, so that the files and values the
    user sees are those of lasR;
  - when the reader has `head n`, which keeps the first points of each chunk
    (FX-16);
  - when a `write_las` with `keep_buffer` writes one file for the run: the
    points of the buffers of the pieces, along the cuts, would be written more
    than once;
  - when a stage that runs over one chunk alone follows a matrix (ST-14);
  - for circle queries and for plain LAS or LAZ files, where EN-25 applies.

  It is cut also when the result of a stage depends on the extent of the
  chunk, whatever the buffer, as those of a cloth (ST-18), of the triangulation
  of `classify_with_ptd` (ST-19) and of the threshold of `classify_with_sor`
  (ST-17) do. Its description says so, and one warning when
  the run is planned names each such stage and what it has one of for each piece
  (D333). With the option `chunk` nothing is cut.

  An `info` does not prevent it: its text describes the source and needs no
  point, and is printed once for the pieces of a chunk (ST-2).

  lasR's `parallel-ept-acquisition` branch does the same for EPT (V12).
- **EN-13.** For every chunk the planner lists the read units of the core
  region and of the buffer, and makes two estimates of points: decoded, which
  is exact for octree sources and drives the bytes to fetch and the memory of
  decoding; and kept, the count of each unit times the share of its XY
  footprint inside the region. For a plain file read partly, kept is the
  file's count times the area share, times 1.5, and no more than is decoded;
  once the boxes of all its units are known (IO-49), it is the sum of that over
  them. A share that cannot be told is 1: of a box or a region so large that the
  numbers leave nothing of it, and of a declared box that is wider than the
  coordinates of the file can be. The footprint of a unit is the part of its
  cube in the declared box of the source. Of a sequential unit (IO-29) the
  memory of decoding is that of a batch of 1,000,000 points and what the cursor
  holds: 16 MiB, or a chunk of formats 6 to 10 when that is longer.
  The units of a chunk are listed when they are asked for, for some chunks that
  follow each other at a time, and not kept for all (EN-42, OQ-176).
- **EN-14.** Planning of a remote EPT source is incremental: the hierarchy is
  loaded for the region of the chunks about to run, pruned by that region grown
  by the buffer (IO-39). A run over a whole dataset, and any automatic split,
  needs the whole hierarchy of the region before the first chunk. The hierarchy
  of a local EPT dataset is loaded whole before its first chunk, whatever the
  region (IO-39, D133). The hierarchy of a COPC file is loaded whole before its
  first chunk, whatever the region (IO-34, D83). `lasr plan` reports what was
  asked of servers for all of this, with the headers, as requests and bytes
  (EN-17).
- **EN-15.** The buffer of a run is the largest of the user's value and the
  needs of the stages that cannot stream. A stage states its need from its
  parameters. To it are added the needs of the earlier stages that change or
  remove points by their neighbours: what a stage sees must be right as far as
  it looks, and what an earlier one did there is right only when that saw its
  own neighbours too. Two `classify_with_ipf` of 3 m ask for 6 m (D339). lasR
  takes the largest need alone (`Engine::need_buffer`). A stage that makes or
  changes the cells of a raster counts from the cells a chunk writes, which
  reach up to one cell beyond its core region (FX-15), and adds the need of the
  raster it reads, when it reads one, to its own. Where that raster and earlier
  stages that change points both have a need, the larger is added and not the
  two: a raster made of such points holds theirs. The buffer is one number for
  the run: every stage that sees buffer points, and `write_las` with
  `keep_buffer`, gets more of them than in lasR when the need of another stage
  is larger here (D138, D142). The region that DM-23 tests is grown by the
  user's value, or by the largest need and a tolerance of 2 × 10⁻⁶ of the cell
  that asks for it when that is more: a point exactly at the end of the need can
  lie beyond it in `f64`, and `snap` (DM-29) reaches 10⁻⁶ of a cell. A need of
  whole cells, or of voxels, grows by √2 where the matrices before the stage
  turn the points by another angle than a multiple of 90 degrees (D323): the
  buffer lies along the axes of what is read, and the cells across them. One of
  a distance around a point does not, such as that of `sampling_poisson`.
  The tolerance does not count in the cells of DM-30, nor in which chunks there
  are and how they are named (DM-18, DM-19). With `independent_files`
  the buffer is 0, and the cells that chunks share may miss points.
- **EN-16.** A pipeline whose stages can all stream is run in streaming mode
  (6.4). A pipeline that reads no points (only headers) reads none.
- **EN-17.** `lasr plan` prints the plan without executing it: chunks, buffer,
  mode, attributes decoded, and the estimates of EN-13 in total. It makes every
  check of `lasr run` before the first point (EN-10), those of the stages among
  them, tells the same warnings, and lists the units of every chunk as a run does
  (EN-14). It reads no point and writes no file. A stage that this version does
  not run yet is a warning, where a run is refused. With `--json` it writes one
  JSON object, with a line for each chunk and each source:
  - `mode` (`no_points`, `streaming` or `loaded`, EN-26), `threads`, `buffer`,
    and `memory`, with the `budget` and what is left of it for `chunks`
    (EN-23), in bytes, both as the run has them;
  - `attributes`: the names `decoded`, and those `left_out` (EN-11), of the
    sources whose headers were read, flags included; both empty when no point is
    read;
  - `sources`: `location`, `kind` and `point_count` of each, null when not known;
  - `chunks`: for each its `index` and `name`; its `piece`, null when it was not
    split (EN-12); the `bounds` of its core region, null when it is empty, and
    its `circle`, null for a rectangle; the indices of the `sources` of its core
    points and of the `buffer_sources` that give buffer points alone; `whole`,
    why it was not split: `mode` (the memory does not depend on its size),
    `stage`, `grid` (its size was given), `circle`, `sources` (it owns points of
    several), `no_octree` or `fits`, and null for a piece; `stopped_at`, the
    number of the `stop_if` stage that stops it (EN-46); `estimate`, with
    `points_decoded`, `points_kept`, `bytes` read and `memory`, null when it
    reads no point; and `error`, null unless it failed (EN-44);
  - `kept_whole_by`: the stage for which no chunk was split, and why;
  - `estimate`: the sums over the chunks, in which a unit counts for each chunk
    that needs it; `bytes_once`, with each byte once; `largest_memory`,
    of a chunk; and `chunks_over_memory`, the number of those that need more
    than there is for chunks, of which it warns.
    `points_kept`, here and of a chunk, is an estimate by area (EN-13): too low
    where points are dense, and too high elsewhere, also more than the points
    there are, since those of buffers count for each chunk. The memory of a chunk
    in loaded mode follows from it and errs with it;
  - `requested`: the `requests` made of servers for the plan and the `bytes` that
    came, for headers, tables of chunks and hierarchies (EN-14); 0 for local
    sources, whose hierarchies cost no request. A run asks for them again.

  Without `--json` it prints text for a person, with the first 20 chunks. The
  layout of the text is not specified, and what an estimate comes to can change
  from version to version. An error found while the units are listed is refused
  as one of plan time, with `--keep-going` it is that of its chunk (OQ-207).

### 6.4 Scheduling and memory

- **EN-18.** All computation runs on one work-stealing thread pool of T
  threads, built once as the global pool, so that the LAZ codec uses it too.
  Decoding read units, running chunks, and loops inside stages all submit
  work to this pool. There are no nested pools and no user-visible
  strategies. A process that made its global pool before, as one that runs a
  second pipeline has, keeps it, with a warning when its size is another.
- **EN-19.** A thread of the pool never waits: not for the network, not for
  admission, not for its turn in an ordered output. Remote I/O runs on its
  own threads (5.2). Each running chunk has a coordinator thread outside the
  pool that waits for data and for its turn, and hands work to the pool. No
  lock is held across a call into the pool. A call that would make a thread of
  the pool wait for an output is an internal error, not a run that hangs.
- **EN-20.** Every job given to the pool catches panics and turns them into
  errors (EN-43).
- **EN-21.** Sums and other reductions of floating-point values are computed
  over blocks of fixed size, 65,536 values, combined in index order, never in
  the order threads finish. lasR merges the partial results of chunks in the
  order threads finish (V40).
- **EN-22.** The memory budget covers the whole process. Its default is 60 % of
  the memory available at start, where available is the smaller of what the
  system reports and what the control groups of the process leave; it is a
  setting. What the system reports is `MemAvailable` of `/proc/meminfo` on
  Linux, the free, inactive and purgeable pages of `host_statistics64` on macOS,
  and `ullAvailPhys` of `GlobalMemoryStatusEx` on Windows. What the control
  groups leave is the least over the group of the process and those that it is
  in: the limit less what the group holds and cannot give back, which is all but
  its file cache, so never more than the limit (D215). In version 2 the limit
  is the smaller of `memory.max` and `memory.high`, above which the kernel slows
  a group down, what is held is `memory.current`, and the file cache is
  `inactive_file` and `active_file` of `memory.stat`; in version 1 they are
  `memory.limit_in_bytes`, `memory.usage_in_bytes`, and `total_inactive_file`
  and `total_active_file`. A group without a limit does not count. When neither
  can be told the budget is 1 GiB, with a warning (D214). The budget is what
  the engine plans with and not a limit that it enforces: the memory resident
  can be more, by what the allocator of the system keeps of freed blocks, by
  estimates that fall short (EN-24) and by what EN-23 does not take off.
  With a budget of 1 GiB and loaded chunks a run on Linux took up to 1,337
  MiB; in those where it was counted, what was allocated at once was within the
  budget (D326).
- **EN-23.** Fixed reservations are taken from the budget first: the caches
  and read-ahead of 5.2, the memory of each raster store (IO-57), and
  every open sink with its waiting pieces (EN-30, IO-66). The rest is for
  chunks. What the first take is the sum of three settings, the limits of IO-11,
  IO-12 and IO-14, 1 GiB with the defaults
  (`SchedulerSettings::reserved_bytes`); with a budget of less than 2 GiB they
  are smaller, so that they take half of it at most (`with_budget`, D222). When
  every source is a local file, which is read without them, they take nothing, in
  a run and in what `lasr plan` prints. The
  points that wait for chunks of one window (IO-50) are reserved too, 256 MiB or
  an eighth of the budget. This one is an estimate and not a bound: the lists of
  the units, of which two windows take another eighth of the budget at most, and
  the points that wait for a second window, which live beside those of the first
  only while its last chunks run, are not taken off. Both at their most at once
  are a quarter of the budget more; no run measured came near it, and to reserve
  them would take that quarter from the chunks of every run.
  The strips and tiles of a compressed raster of `load_raster` that are kept
  unpacked for the next chunks (IO-59) are reserved as well: those that one row
  of chunks meets, for all files of a run an eighth of the budget at most, and
  those of a second row while all stay within 256 MiB. Chunks by file or by
  query have no rows. Of theirs so many are kept that at most a tenth of what
  there is would be unpacked again, told from the chunks in their order: between
  two chunks that meet the same strip, all count that these and those between
  them meet, and those that can run beside the two (EN-24), as many before the
  first and after the second as run at once beside one. A chunk that takes far
  longer than those beside it can lead to more. A grid gets that too where it is
  more than a row. When all chunks together meet more than 4,194,304 strips and
  tiles, they are not looked at one by one, and a row stands for what they need,
  as high as the highest chunk and as broad as all. Where an eighth of the
  budget has no room for that, the plan warns, with the budget that has (D350).
  A run with a remote raster takes the settings of the I/O layer off like one
  with a remote point cloud.
- **EN-24.** Chunks are started in their order. A chunk is admitted when the sum
  of the memory estimates of the running chunks plus its own fits what EN-23
  leaves, or when no chunk is running. The estimate of a chunk is asked for when
  the one before it was started, and no further ahead, since it may need the
  hierarchy of a remote source (EN-14). The other chunks run and end meanwhile.
  An estimate that fails is an error of its chunk (EN-43, EN-44). It is made
  again just before the chunk starts, with what was learned since: the boxes of
  the pieces of a file (IO-49), and by how much a chunk of the same source kept
  more points than it was estimated to, since a source can declare a box that is
  wrong and possible. A running chunk that keeps more than it was let in with
  counts with what it keeps, so that no other starts beside it; chunks that
  already run are not stopped. As long as the points that a chunk keeps are
  estimated by the box that a source declares, it counts for what fits, while it
  waits and while it runs, with what it may come to keep: all points that it
  decodes, until the first units of the source are decoded, eight of a plain
  file and one of an octree, and from then on the points by the box that all units
  decoded so far speak of, where that is smaller than the declared one (D240).
  It is the box around those units, as many times larger as the file has more
  points than they have; or just that box, when each unit lies in most of it, as
  in a file without an order, and for an octree, whose root has points
  everywhere. So a chunk waits when a wrong box could take the run beyond its
  budget, and only then (OQ-294); it holds nothing while it waits, and one alone
  starts in any case. What a stage holds beside the points of the chunk counts
  too: what it takes for each point, for all points that the chunk decodes, up
  to the most that it holds at once, as the points that `write_las` has waiting
  to be encoded; and 1 MiB at most for the buffer of its file. The most goes by
  the points of the sources only where a header counts them, since a VPC and
  `ept.json` can say too few. No warning follows from it (EN-25). At most two
  chunks for each thread of the pool run at once, whatever the memory (D214):
  each has a thread of its own, and small chunks would otherwise all start. When
  the system refuses such a thread while other chunks run, it is asked again
  once one of them has ended, and the run gives one warning, as that chunk
  starts; when none runs any more, it is asked again for half a second, since a
  thread leaves the system a moment after its chunk ended.
  A raster that later stages take counts with the cells of the buffer (DM-30),
  which can be many more than those of the core region.
- **EN-25.** A chunk that needs more than EN-23 leaves, with one unit at a time
  (EN-26) and 2.5 MiB for its decoder, runs alone. `lasr plan` tells the same
  chunks; the memory that it lists for each is without the decoder. The first of
  them is told before it starts, with its estimate and the memory that there is,
  since the system may end the run for it; the warning suggests the `chunk`
  option when it applies. When there were more, a second warning at the
  end of the run gives their number and the largest estimate. When the error of
  a chunk ended the run, the chunks after that one do not count; when a signal
  did, those count that the run had come to, which depends on time.
- **EN-26.** Loaded mode: the read units of a chunk are decoded in parallel,
  assembled into one point cloud in unit order, then the stages run in order.
  The sources come in the reading order of FX-16, but in the order of the
  catalog when a stage goes by the points around a point (FX-17 to FX-24, ST-19,
  D345); `head n` counts in the reading order in either case. As many units are
  in work at once as the memory for chunks allows, one at least; of a chunk that
  is beyond it with one (EN-25), as many as take an eighth of what the rest of
  the chunk does. What they took a stage may use once all are decoded:
  `rasterize` does for cells that hold a large part of the points.
- **EN-27.** Streaming mode: each batch goes through the stages on its own
  and is dropped. Batches of one chunk are processed in parallel. Memory is
  proportional to the batch size and the thread count, not to the chunk: a
  streaming `rasterize` adds the cells a batch touches to the raster store
  and holds no window of the whole chunk. With `--keep-going` it gathers the
  cells that the core points of the chunk fall in and adds them at its end, so
  that a chunk that fails leaves nothing; the estimate of the chunk counts them
  (D269). A LAZ file without a usable chunk
  table is read through a sequential cursor to be so (D44, IO-29).
- **EN-28.** The engine measures the resident memory of the process during
  the run and reports the peak: the one that the system keeps, when it rose
  during the run, and otherwise, when the process held more before the run, the
  highest of what was seen every 50 ms.

### 6.5 Stage contract

Stages are objects that hold parameters only. They are shared by all chunks
and never cloned. Everything that changes during a run lives in the chunk
being processed, or in a sink or reducer owned by the engine. This replaces
lasR's `clone()`, `merge()` and `sort()`.

A stage provides:

- a description: name, result key, identifier, buffer need, attributes read,
  written, added and removed, the kind of product it makes, whether it can
  stream and under which condition, whether its result depends on the order
  of points, whether it prevents the automatic split (EN-12), and an estimate
  of the memory it needs per point and per unit of area;
- its making from the read plan: it checks its parameters and connections, and
  creates nothing (EN-10);
- `told`, called first: the memory budget of the run, and whether it keeps
  going (EN-44);
- `prepare`, called once before reading: it creates the files of the run that
  the stage writes, and their spill files. `needs` says what memory it takes
  beside the chunks and for each of them, and `sink` gives its ordered output
  (EN-30);
- the calls of a chunk: `begin`; `points`, on the thread pool, which gets the
  points and may change them; `take`, with what each call of `points` gave, in
  reading order; `end`; and `commit`, once every stage of the chunk has ended,
  where the files of the chunk get their names (EN-37). `merge` comes last, when
  every stage has committed: what a chunk adds to a product of the run that
  cannot be taken back, such as the cells of a raster (D269). What goes wrong in
  a chunk from there on ends the run, with `--keep-going` too;
- the calls of the run, in a single thread: `join`, with the output of each
  chunk in the order of the chunks, while others still run (EN-31); after the
  last chunk `finish` of every stage, then `result` of every stage, which gives
  its element of the result (EN-9) and commits its merged file.

A stage commits or discards each file that it creates. One that is forgotten,
when all else went well, is an error of the chunk or of the run: the result
would name a file that is not there.

The same calls serve both modes. In loaded mode `points` is called once, with
the whole chunk, and a stage goes from `begin` to `end` before the next one
begins; in streaming mode the stages of a chunk begin together, `points` is
called for each batch, several at a time, and the stages end in their order. All
calls of a chunk but `points` are made on its own thread, and may wait.

| A chunk that | gives a stage |
|---|---|
| has no point, or none left (EN-46) | `begin`, `end`, `commit` and `merge`, without `points` |
| a `stop_if` before the stage stopped (EN-47) | nothing, `join` included |
| failed in a run that keeps going (EN-44) | `join` without an output |

A sketch, to fix ideas. Names and signatures are not normative.

```rust
pub trait Execute: Sync {
    type State;
    type Part: Send;
    type Output: Send;
    type Sum: Default + Send;

    fn told(&mut self, run: RunKind);
    fn needs(&self, threads: usize) -> Needs;
    fn prepare(&mut self, files: &OutputFiles) -> Result<()>;
    fn sink(&self) -> Option<&dyn Ordered>;

    fn begin(&self, chunk: &StageChunk) -> Result<Self::State>;
    fn points(
        &self,
        chunk: &StageChunk,
        points: &mut Arc<PointCloud>,
    ) -> Result<Self::Part>;
    fn take(
        &self,
        chunk: &StageChunk,
        state: &mut Self::State,
        part: Self::Part,
    ) -> Result<()>;
    fn end(
        &self,
        chunk: &StageChunk,
        state: Self::State,
    ) -> Result<Self::Output>;
    fn commit(
        &self,
        chunk: &StageChunk,
        output: &mut Self::Output,
    ) -> Result<()>;
    fn merge(
        &self,
        chunk: &StageChunk,
        output: &mut Self::Output,
    ) -> Result<()>;

    fn held(&self, output: &Self::Output) -> usize;
    fn join(
        &self,
        run: &StageRun,
        sum: &mut Self::Sum,
        chunk: &Chunk,
        output: Option<Self::Output>,
    ) -> Result<()>;
    fn finish(&self, run: &StageRun, sum: &mut Self::Sum) -> Result<()>;
    fn result(
        &self,
        run: &StageRun,
        sum: Self::Sum,
    ) -> Result<Option<StageResult>>;
}
```

- **EN-29.** A stage with a `filter` applies its operation to the points that
  match and leaves the others untouched. Three stages use the filter
  differently: the reader and `filter_grid` keep only the points that match and
  drop the others, `filter_grid` as in lasR (V304, FX-19); the stage `filter`
  (`delete_points`) deletes the points that match, and with no condition it
  deletes every point. Points are also removed by the `sampling_*` stages and by
  `filter_grid`.
- **EN-30.** An ordered sink receives pieces keyed by the place of the chunk in
  the order of chunks, which unlike its index (DM-17, EN-12) has no gaps and is
  that of one chunk only and, in streaming mode, by the index of the batch in
  its chunk. The engine commits pieces in key order. A piece that arrives early
  waits in its final encoded form, in memory up to a limit that is part of the
  budget (EN-23), then in a spill file (EN-37), whose list of pieces counts in
  the same limit and has a quarter of it to itself; when both are full the
  producer is held back. The limits are 64 MiB and 16 GiB for each sink (D214).
  A spill file that cannot be written, as on a full disk, counts as full. The
  piece whose turn it is needs no room and is never held back, and a chunk gives
  its pieces in their order: the chunk that all others wait for thus always goes
  on, since it is the first that has not ended and was started before them
  (EN-24). The sink is told when a chunk has ended. One that failed in a run
  that keeps going (EN-44) is taken back out of the output (D212).
- **EN-31.** A reducer receives one partial result per chunk and combines
  them in chunk order, while the run goes on, so that it holds their sum and not
  all of them. The results of chunks that ended wait for the first that has not.
  Each counts with 2 KiB and with what the stage says that it holds beyond, and
  together they have a sixteenth of the budget at most (EN-23). A chunk whose
  result finds no room waits with it, but the first never does, as in EN-30.
  Partial results that are merged across
  chunks (counts, histograms) are exact integers or follow EN-21.

### 6.6 Products and connections

- **EN-32.** A product is immutable once made. It is addressed by the
  identifier of the stage that made it. Chunk products (a raster window, a
  triangulation, features) live as long as their chunk, and what they hold
  counts in its memory, beyond its estimate too (EN-24). A product of the run (a
  matrix) is there before the first chunk, and counts in the
  reservations (EN-23). A stage that "modifies" a connected raster (`pit_fill`,
  `focal`) makes a new product.
- **EN-33.** A raster loaded from a file is read by window: each chunk reads
  the part it needs (IO-59). It is never held whole for the run. The plan opens
  the file, so that the size of its cells counts in the needs of EN-15, and the
  estimate of a chunk (EN-24) has the bytes of its window and of reading it. The
  window is a product of the chunk: the cells that meet its core region with the
  buffer of the run, and one more on each side. Where a matrix moved the points
  before a stage takes the raster, it is the box of the moved region, with the
  heights that the headers declare when the matrix tilts.
  It is read in parts of some 4 MiB, or of one row of strips or tiles, and the
  run is asked before each whether it goes on (EN-45).
  Points can be in the raster and beside the window all the same: when a header
  declares too small a box (DM-24), and when a stage changed Z before a matrix
  that tilts. For a stage that looks points up, the engine then reads the cells
  that these are in, and those whose centres are around them, before the stage
  gets the points, many strips and tiles at once: a point never takes the value
  of a neighbour because its own cell was not read (D346). The nearest cell with
  a value, for a point whose own has none (D250), is looked for among the cells
  that the chunk has, and such a point is not sure (ST-13).

### 6.7 Output files

- **EN-34.** Output names follow lasR (`StageWriter`). A name that contains
  `*`, `{CHUNKNAME}`, `{XCENTER}`, `{YCENTER}`, `{XMIN}`, `{XMAX}`, `{YMIN}` or
  `{YMAX}` makes one file per chunk. Coordinates are those of the box of the
  core region of the chunk, that around the disc for a circle, rounded to the
  nearest integer, halves away from zero, as lasR does (`std::llround`); when the
  core region is empty (DM-19), those of the box of the query, not clipped to the
  catalog, where lasR takes a clipped box whose minimum is above its maximum
  (D203). A plain name makes one merged file. The name of a chunk comes from that
  of a source, which a VPC chooses: a tag in it is a part of the name (V227), and
  one that is empty, holds a separator, or would make a directory of the output
  `.` or `..` is an error, so that no file leaves the directory that the user
  gave. On Windows so is a name that Windows does not have. An output is a local
  file: a URL or a `/vsi…/` name is refused.
- **EN-35.** The names of all output files are computed at plan time. Two
  outputs with the same name after expansion, and an output that is an input of
  the run once both paths are made canonical, fail the run before reading. lasR
  compares nothing (V228). The files of EN-48, the report and the result count
  as outputs. A path is canonical without links, `.` and `..`, also where its
  last parts are not there yet; on macOS and Windows without the case of its
  letters, whatever the disk does with it. Two files that are there are also one
  when the disk says so (device and inode, on Windows the volume and the number
  of the file): hard links, two mounts of one directory, names on a disk that
  ignores case. So are compared an output that is there and every file in the
  directories of the tiles and of the hierarchy of a local EPT dataset that is
  read, links followed; they are listed once, and only when an output is there.
  Not found are: outside macOS and Windows two new outputs whose names differ in
  case on such a disk; two new outputs in two mounts of one directory; files of
  a disk that gives them no number; and those of a network share that is mounted
  twice under different device numbers. An output is refused too when it is the
  directory of another, is there and is no regular file or may not be written
  to, or lies among the tiles or the hierarchy files of an EPT dataset that is
  read, whose directories are looked for beside the `ept.json` as given and
  beside the file that it leads to. A text of EN-48, the report or the result
  may go to a terminal, a pipe, a device, or an open file of a process
  (`/dev/stdout`, `/dev/fd/3`, `/proc/self/fd/3`, no other name of `/proc`): it
  is added there, and nothing is replaced. One that is not open is refused.
- **EN-36.** Parent directories of outputs are created. An existing file is
  replaced when its replacement is committed, not before. On Unix the new file
  then takes the read, write and execute bits of the old one, and until then only
  its owner may read it. It is a new file in all else: its owner and its group
  are those of the run, so that the bits of the group may be for another group,
  and access lists, extended attributes and, on Windows, permissions are those
  that the system gives a new file there. Other hard links to the old file keep
  its content. An output whose name is a link is written where the link leads,
  and the link stays.
- **EN-37.** A file is written under a temporary name beside its final name
  and renamed when complete (committed). The temporary name is
  `<name>.<16 digits>.part`, created only if no file has it, so that two runs
  never share one. Before it is renamed, the file is sent to the disk (D205):
  on macOS with `F_FULLFSYNC`, or `fsync` where a share refuses that.
  Spill and scratch files are created beside the output they belong to, or in the
  directory given by the user, which is a local one under the rules of EN-34,
  checked before reading. A spill file is made before anything is read (EN-10).
  They lose their name as they are created or, on Windows, when they are closed,
  so that nothing is left of them however the program ends. A per-chunk file is
  committed when its chunk completes; a merged file, and a VRT with its files
  (IO-58), at the end of the run.
- **EN-38.** Merged outputs are assembled in chunk order: points and features
  are appended in that order (EN-30); raster cells follow DM-32.
- **EN-39.** After a failure or a cancellation, committed per-chunk files stay
  and everything uncommitted is removed, with the directories that were created
  and are empty, unless the user asks to keep partial outputs, which are then
  left under their temporary names. Once the run has ended, nothing is created
  or committed. A process that is killed (`kill -9`) removes nothing: its
  `.part` files stay, and the directories it created, but no scratch file, and
  no incomplete file under a final name. The files that a VRT lists are
  per-chunk files that are committed at the end of the run, with it (IO-58), which
  says what a process that is killed there leaves. No later run removes a `.part`
  file, since another run may be writing it.

### 6.8 Determinism

- **EN-40.** For a given pipeline, catalog, version and platform, the outputs
  are the same for any thread count and any timing: same points in the same
  order, same raster cells, same features in the same order, same result
  JSON. Point cloud and raster files are the same bytes. Across platforms the
  outputs agree except in the last bits of metrics that call mathematical
  functions of the platform (`sd`, `skew`, `kurt`).
- **EN-41.** A stage that draws random numbers for a chunk derives their seed
  from a run seed, the index of the chunk, the number of the piece when the
  chunk was split (EN-12), 0 when it was not, and the batch index, never from
  time or thread identity. The place of a chunk in the order would do as well
  but for this: it moves when an earlier chunk is split, and the index does not.
  The function that makes it is a part of the result of a run (SplitMix64 over
  the four numbers) and does not change.

  The stages `sampling_*` draw otherwise: they order points by a seed that all
  chunks share, so that they agree on a voxel across an edge (D271, FX-18):
  `mix(mix(run) ^ n)`, `mix` being a step of SplitMix64, `run` the seed of the
  run and `n` the place of the stage in the pipeline, counted from 0
  (`Order::of_stage` of `lasr-algo`). Neither the chunk nor the batch is in it.
  Without the place, a point that one stage kept for its low rank among many
  would have the same low rank in the next.

### 6.9 Errors, cancellation and skipped chunks

- **EN-42.** No input can make the process crash or hang. Malformed data is an
  error with context: stage, chunk, source, byte range. No allocation is
  sized from a field of an input without a bound derived from the size of
  that input, and no object is read whole without a maximum
  (IO-15). A range is as long as its reader asks for. What is read of the
  records of a file is bounded whatever its header or its server says (IO-33,
  D134). A unit that is asked for whole because a table of its file lists it, a
  node of a COPC file or a LAZ chunk, is read when it is as long as the memory
  budget at most (EN-22), the whole of it and not what other chunks leave: a
  setting (`max_unit_bytes`, 4 GiB when no engine sets it, D220), whatever the
  table, the file or the server says. A chunk of the run with a longer unit than
  the others leave runs alone, with the warning of EN-25. LAZ chunks that are
  longer together are fetched one after the other, and a longer chunk of point
  formats 0 to 5, like a file without a usable chunk table, in the pieces of
  IO-29. A longer node, a longer LAZ chunk of formats 6 to 10, and a chunk table
  whose list takes more (IO-33), are errors that name the file, the unit, its
  bytes and the setting: a node before anything of it is asked for, a LAZ chunk
  by the lengths that its first bytes give. They end the run (`concerns_run`),
  also with `--allow-missing` and `--keep-going`, since the file may be sound, and
  what a run gives must not depend on the memory of the machine (D217, D221). The
  memory for the body of an answer is reserved as the body arrives, twice what
  has come at most, and not on the word of its headers.
- **EN-43.** The first error cancels the run. The first is the one that a single
  thread would meet, chunk after chunk and in a chunk batch after batch, not the
  first in time, so that a run gives the same error for the same input whatever
  the threads do (EN-40): an error of the network or of a disk can still come at
  another place each time. For this the chunks before the one that failed run to
  their ends, since one of them may fail too, and pieces that chunks gave to an
  output before the error are written, since the output may refuse one. No chunk
  is started any more, and those after the one that failed stop at their next
  check; once none before it runs, the I/O of the run is cancelled (5.2), which
  ends what they wait for. What a chunk fails by is what it needs itself,
  whichever chunk decodes it: when one decodes a unit for others (IO-50) and
  what the index names for it (IO-48) is sound, damage behind that is not its
  error, but that of each chunk that needs it, so that with `--keep-going`
  (EN-44) the same chunks fail for any number of threads. A piece without an
  index of which X and Y can be read by themselves (IO-49) is needed by the
  chunks that these have a point for; any other, whose box is not known, by
  every chunk that reads the file. Which of the later
  chunks completed, and left their per-chunk files (EN-39), does depend on time.
  The error is reported once, with its context. A panic in a job is reported as
  an internal error with its location, which is that of another panic only when
  two of the same text come in jobs that run at the same time and one was in a
  parallel loop, which hands it to another thread; one of a thread that reads
  headers for the catalog, or that opens an EPT dataset, names the file that was
  read: the `ept.json`, or the tile when it came while a probe tile was opened.
  The message says that it is a defect of lasr-rs to be reported. The catalog of
  a run ends with it, and it is not taken for an error of that file, for which
  something could be left out (EN-44); `lasr info` names the source and prints
  the others (D173, CL-4). The thread goes on with the next file. The text of
  such a panic, and of one in an attempt of a request (5.2), is repeated only
  when it is a literal of the

  code: one made as the program ran may hold a part of a location that no
  message shows (IO-4). The program prints on standard error the place of each
  panic in the code, once for each place, without its text, and what called it
  when `RUST_BACKTRACE` asks. One in the bookkeeping of the I/O scheduler
  cancels the run, and its message is the error of every remote read not yet
  given (D130, 5.2).
- **EN-44.** With the option to keep going, a chunk that fails is reported on
  standard error as it fails and recorded in the run report (EN-49), as an
  object with its `index`, `name` and `error`, and in `files` the names of the
  files that it had committed before it failed (OQ-212), in chunk order; the
  other chunks run, and the exit status is 1. A panic in the work of a chunk is
  such a failure (D213); one of an output, or of a stage outside of its chunks
  (6.5), ends the run. The result keeps the shape of EN-9: the elements of the
  stages hold what the other chunks produced, a failed chunk listing no file and
  giving the metric values of a chunk without core points (ST-3, D25). No
  element is added for failed chunks, because the result is the array of stage
  results that lasR's front ends read, and an element that is not a stage's
  would break them. An error that says that the run has ended, by a cancel or by
  a panic of the scheduler (IO-17, D130), is not that of a chunk: the run stops
  with it, as EN-43 says, since every later remote read would fail with it too.
  The same holds for every other error that IO-17 says ends the run: one that
  leaves open whether the data is there, such as that of a server that is
  overloaded after all retries or of a machine without a file descriptor left
  (D145, D149, D162), or an answer that is no tile or page of an EPT dataset
  (D163, D165, D171) or no LAS or LAZ file (D172) at all; a panic while a header
  is read (EN-43), a defect of lasr-rs that says nothing of the file; that of an
  EPT dataset whose tiles do not hold the points of their nodes (IO-40, D132),
  and that of a COPC file of which a node holds points outside its cube, once a
  query left nodes out (IO-34, D161), since chunks done before may be short;
  that of a `.lax` index that the points show to be wrong (IO-48, D191), for the
  same reason; and that of an EPT dataset whose hierarchy is too large (IO-39,
  D159), which cannot be read whole whatever comes next. `Error::concerns_run`
  is true for all of them. A COPC file that is too large (D87) is an error of
  that file: its hierarchy is read whole before any of its points, so that no
  chunk was made from it, and each query finds the same. So is one whose
  hierarchy is damaged (D84).
- **EN-45.** A signal that asks the program to stop cancels the run at once, the
  chunks before a failed one included: no chunk is started, no piece of an
  output is written and no request is made any more, and running chunks stop at
  their next check. The signals are `SIGINT`, `SIGTERM` and `SIGHUP`, and Ctrl-C
  and Ctrl-Break on Windows (D216). A `SIGINT`, or a Ctrl-C or Ctrl-Break, that
  comes half a second or more after the first signal of any kind ends the
  program at once, as if nobody listened, for a run that is stuck where nothing
  is checked. Every other signal after the first is ignored: one often comes
  twice, as when a terminal is closed, from `timeout`, or from a program that
  passes a Ctrl-C on, and who sends `SIGTERM` or `SIGHUP` follows with `SIGKILL`
  when it matters. A program that was started with one of them ignored, as by
  `nohup` or by a shell that starts it in the background, goes on ignoring that
  one. The error of the run is then the signal, the first that came, also when a
  chunk had failed before, and the exit status is 130 for `SIGINT` and on
  Windows, 143 for `SIGTERM` and 129 for `SIGHUP` (CL-1). A signal that comes
  after the last chunk, while the stages finish, ends the run too, as long as no
  file of the run has its name: from the first on they all get theirs, and a
  signal changes nothing, unless something is left that goes to standard output,
  a pipe or a device: the result, or a result or a report whose file is one.
  Nobody may ever read it (OQ-230): the signal ends the program at once with its
  status, and what is not written by then is not, whether it came before the
  first byte or after it. A run that a signal ended
  writes no report to a pipe or a device. A log, a progress or a timings file
  that is a pipe waits for its reader before the run starts, when a signal ends
  the program too; one whose reader stops reading holds the run until the second
  Ctrl-C. It is closed when the run has ended, before a result or a report goes
  to a pipe, so that one script can read one after the other.
- **EN-46.** When a chunk has no point left after a stage, the remaining
  stages are skipped for that chunk, as in lasR; `summarise` still counts its
  area (D192), and with metrics gives the chunk its row (ST-3, D25). A
  per-chunk raster file is
  still written, all no-data, and listed in chunk order (lasR lists wrong
  names, V34), but none for a chunk whose core region is empty (DM-19), since it
  has no window: lasR ends the run there with an error of GDAL (D203); no
  point cloud file is written for a chunk without core points (lasR writes one
  of 0 points for a chunk of buffer points, V35); a merged
  raster covers the grid of DM-27 even when no chunk held a point, and also when
  no query meets a source, so that there is no chunk.
- **EN-47.** `stop_if` is decided at plan time, from the core box of the
  chunk (`outside_bbox`: the boxes do not meet, with strict comparisons) or
  its index (`chunk_id_below`: the index is less than `index − 1`). When
  the core region is empty (DM-19), the box is that of the query, not clipped
  (D203). The stages
  from `stop_if` on are skipped for such a chunk, and the chunk is not read
  when no earlier stage needs its points. A stopped chunk produces nothing in
  the skipped stages: no file, no entry in their results, no metric value;
  EN-46 does not apply to it. This holds in both modes; lasR honours
  `stop_if` only in loaded mode (V18). In loaded mode lasR does the same: its
  `Engine::set_chunk` stops before the later stages get the name of a
  stopped chunk, so they write nothing for it. In streaming mode lasR
  crashes where lasr-rs writes the raster of the chunk kept and no file for
  the others (`stop_if_streaming_rasterize`).

### 6.10 Progress, logs and the run report

- **EN-48.** Progress goes to standard error: chunks done, points read, bytes
  fetched. `progress_file` holds the percentage of the chunks done, a number
  from 0 to 100, rewritten as the run goes, as lasR does. It is 0 from the
  start. A chunk that failed counts as done (`--keep-going`), and 100 comes when
  the run has gone through its chunks and its files are committed, also when
  some failed (D207), so that who waits for it does not wait for ever; a run
  that an error or an interrupt ends never reaches it. The files of the result
  and of the report are written before it, and it does not come when one of them
  cannot be (OQ-211); one that is a pipe or a device comes after it, since its
  reader may never come. `log_file` holds the processing options and one line per
  chunk, and `profile_file` per-stage timings; their text is not specified
  (`processing_log_files` keeps lasR's for reference only). The three are
  written under their own names from the start, and stay after a failure. One
  that cannot be created fails the run before reading; one that can no longer be
  written gives one warning, and the run goes on (V230).
- **EN-49.** A run report in JSON is available on request. It holds, per stage,
  time and points in and out; the I/O counters of IO-13; the peak memory; the
  plan estimates beside the measured values; skipped units (IO-17), failed
  chunks (EN-44), points outside declared bounds (DM-24), the warnings and the
  partial outputs that were kept (EN-39). Each list names 1,000 entries at most,
  of skipped units 1,000 pages and 1,000 tiles, the first in the order of the
  chunks or of the catalog, and counts the others. Of warnings and of failed
  chunks no more than these are printed either. The points of a stage are those
  of the chunks that did not fail. A value that is not known is `null`: the
  bytes read when a source is local (OQ-213), and what a chunk took in truth.
  The report is the same for any number of threads, but for times, memory and
  what depends on time by its nature, such as the counters of IO-13.

## 7. Filters, metrics and spatial indexes

### 7.1 Conditions

- **FX-1.** A condition is `attribute operator values`, as in lasR
  (`PointFilter.cpp`). Operators: `==`, `!=`, `>`, `>=`, `<`, `<=`, `%in% a b
  …`, `%out% a b …`, `%between% a b` (a ≤ value < b) and `%outside% a b` (value
  < a or value > b). When a is greater than b the two are swapped. The operator
  is the first found in the order `%between%`, `%outside%`, `%in%`, `%out%`,
  `==`, `!=`, `>=`, `<=`, `>`, `<`; values are separated by single spaces. A
  value is a decimal number or an infinity (`Inf`), and the whole text between
  spaces. A condition without operator, without attribute or with another
  number of values is an error, and so is an attribute that holds `<`, `>`,
  `=`, `!`, `&` or an operator, as in `5 < Z <= 10` and `Z < 10 & Z >= 5`: the
  message says to give several conditions as several filters (D124). lasR reads
  the number that a value starts with, takes such an attribute for one that is
  not there, and keeps points that nobody asked for (V151).
  No condition is true for a stored value that is not a number (D121). The
  point is dropped by each of the ten operators: `==`, `>`, `>=`, `<` and `<=`;
  `!=`, although the value is not equal to a; `%in%`, and `%out%`, although it
  is not in the list; `%between%` and `%outside%`. So `v == 2` and `v != 2` do
  not share out all points when some have no number, and no condition selects
  those. lasR keeps them with every operator but `==` and `%in%` (V158).
- **FX-2.** Several conditions on one stage are combined with "and". An empty
  text is no condition.
- **FX-3.** `|Attribute|` means the absolute value of the attribute, in
  conditions and in metrics.
- **FX-4.** Conditions are compiled once and evaluated on whole columns,
  producing a bit mask, on the values of DM-16.

### 7.2 Reader flags

lasR passes reader filters that start with `-` to LASlib, which accepts the
whole LAStools flag set; its EPT reader ignores all of them but `-depth`, and
other stages ignore them silently. This engine supports a subset, for every
kind of source (section 12, V9), and the filter `head n` that lasR 0.23
added (FX-16).

- **FX-5.** A filter string that starts with `-` and no number (`-5 < Z` is a
  wrong condition, FX-1) holds one or more flags with their arguments,
  separated by spaces. Flags are accepted on the reader
  only; on another stage they are an error. An argument that a flag does not
  take, a missing one, and text after the number of one are errors; LASlib
  passes over the first and the last (D124, V151).
- **FX-6.** `-depth N` limits the octree depth (IO-35).
- **FX-7.** Flags that test one point are supported, with LASlib's bounds:

  | Flag | Points kept |
  |---|---|
  | `-keep_first` | Return number 1, or 0 |
  | `-keep_last` | Return number not below the number of returns |
  | `-keep_single` | One return |
  | `-keep_class c …`, `-drop_class c …` | Those of the classes, or the others. The classes are 0 to 31, as in LASlib, whose limit is an error here too; a condition on `Classification` takes any class |
  | `-keep_return r …`, `-drop_return r …` | Those of the return numbers, 0 to 15, or the others |
  | `-keep_z a b` | a ≤ Z < b; the two are not swapped |
  | `-drop_z_below a`, `-drop_z_above b` | Z ≥ a; Z < b |
  | `-drop_withheld`, `-drop_overlap` | Those without the flag |
  | `-keep_scan_angle a b` | a ≤ angle ≤ b, in 32 bits, as LASlib compares, so that a point on a bound can be missed (D126); the two are swapped when a is greater |
  | `-keep_intensity a b`, `-keep_intensity_above a` | a ≤ intensity ≤ b, not swapped; intensity > a |
  | `-keep_point_source id …`, `-drop_point_source id …` | Those of the sources, or the others |

  This is the list: it holds the flags of lasR's tests that test one point.
  A point must pass every flag, but `-keep_class` flags that follow each other
  add their classes up, and so do `-keep_return` flags, in one filter string
  or in several, as in LASlib (`flag_several`). Return numbers above 7 are
  those of the file (V29).
- **FX-8.** `-keep_every_nth N` is supported and keeps the points whose
  record number in their source, counted from 1, is a multiple of N,
  whatever the other flags. LASlib counts along the stream it reads, which
  differs when a chunk reads several files (V42,
  `reader_keep_every_nth_query`), and counts only the points that the flags
  before it kept (V153, `flag_every_nth_after_class`). A by-file chunk reads
  its own file first, so the two agree there (`reader_keep_every_nth`). In
  an octree source the number is that of the point in its COPC node or EPT
  tile, each counted from its own start: a unit with fewer than N points keeps
  none, and the points kept do not depend on which other units are read, nor
  on their order (D122). lasR counts along the stream of a COPC file
  (30 points for `-keep_every_nth 100` on `pdrf6/dataset.copc.laz`, where the
  nodes give 29), and ignores the flag on an EPT source (`ept-test-multi`; both
  run in the reference image).
- **FX-9.** Flags that draw random numbers (`-keep_random_fraction`,
  `-drop_random_fraction`), that compare points with each other
  (`-drop_duplicates`), that change coordinates (`-translate_z`, `-scale_z`
  and the like), and any other flag, are an error that names the flag.
- **FX-16.** `head n`, with n a whole number above 0, in the filter of the
  reader, on every kind of source (D24). Each chunk keeps exactly the first
  n of its points, core and buffer (DM-23), that pass the other conditions
  and flags of the reader, or all of them when there are fewer; the others
  are dropped. "First" is in this reading order: the sources of the chunk,
  its own source first for a by-file chunk and then the others in catalog
  order; the read units of an octree source in key order, by depth, then x,
  y, z; the records of a file or of a read unit in their order. The points
  kept are the same in both modes and for any thread count. The reader need
  not read further once it has them. Buffer points count: the core points
  of a chunk can be fewer than n (`reader_head_buffer`). Any other text
  after `head`, `head n` given twice (V151), and `head n` on another stage,
  are errors at plan time.
  lasR 0.23 added the filter (lasR issue 245) and keeps the same points in
  both modes (`reader_head`, `reader_head_streaming`,
  `reader_head_condition`, `reader_head_flag`, `reader_head_tiles`: 100
  points in each of four chunks; `reader_head_buffer`: 5 core points for
  `head 10`, the first 10 points read holding 5 buffer points). Its builder
  of the reader checks n and that of `write_las` refuses the filter, but its
  engine ignores the filter on another stage and on an EPT source (V61),
  and checks n only when a chunk starts.

### 7.3 Metrics

- **FX-10.** A metric name is `attribute_function`, as in lasR
  (`Metrics.cpp`). Without an underscore the attribute is `Z`. Functions:
  `max`, `min`, `mean`, `median`, `sd`, `cv`, `sum`, `count`, `mode`, `pNN`
  (percentile, 0 to 100), `aboveNN`, `skew`, `kurt`. The attribute may be an
  alias (DM-5) or an absolute value (FX-3), as in lasR. The name is split at
  its last underscore, so that an attribute whose name holds one can be used,
  and nothing may follow the number of `pNN` and `aboveNN`; lasR splits it at
  the first and ignores what follows the number (D123, V150).
- **FX-11.** The formulas are lasR's (`Metrics.cpp`), over the n values
  `x` of the points of a cell or a chunk, in 64 bits unless said otherwise:
  - `max`, `min`, `sum`, `count`; `mean` is `sum / n`;
  - `sd` is `sqrt(Σ (x − mean)² / (n − 1))`, no-data under two points;
  - `cv` is `sd / mean`, not a percentage, divided in 32 bits from the
    `f32` mean and `sd`, as lasR does; no-data when the mean is 0 or the
    no-data value, or `sd` is no-data, as in lasR;
  - `pNN`, with the values sorted in ascending order and numbered from 1,
    is `x(⌊r⌋) + (r − ⌊r⌋) × (x(⌈r⌉) − x(⌊r⌋))` with
    `r = NN / 100 × (n − 1) + 1`, every operation of `r` in 32 bits up to 2²⁴
    values, as lasR computes it (`MetricManager::percentile`; R's quantile
    type 7), and in 64 bits beyond, from the decimal number NN (V152); `p0`
    is the least value and `p100` the greatest; `median` is `p50`. Up to 2²⁴
    values this is lasR's result to the last bit, but for `p0` and `p100` with
    an infinite value at that end: they are infinite, where the formula gives
    a value that is no number, and the result JSON has `null` for both;
  - `aboveNN` is the number of values strictly above NN divided by n, in
    32 bits;
  - NN is a decimal number (`z_p97.5`, `z_above2.5`), read as an `f32`, as
    lasR reads it with `stof`; for `pNN` it lies between 0 and 100;
  - `skew` is `m3 / m2^1.5` and `kurt` is `m4 / m2²`, with
    `mk = Σ (x − mean)^k / n`: moments of the population, `kurt` not in
    excess, mean and moments in 64 bits (lasR uses a mean rounded to 32
    bits, V44); both are no-data under two points, as in lasR, and when
    all the values are equal (lasR gives NaN, or ±1 and 1 through its
    32-bit mean, V56);
  - for `mode`, lasR keeps the value of the first point when it is among
    the most frequent, else the first of them in the order of a hash
    table; here the smallest of the most frequent values wins (V26);
  - `aboveNN` counts every point: above 2²⁴ points lasR's counter in 32 bits
    stops (V152);
  - values that are not numbers are passed over by `max`, `min`, `mode` and
    `aboveNN` (whose n counts them), and make `mean`, `sum`, `sd`, `cv`,
    `skew`, `kurt`, `median` and `pNN` not a number (V156).
- **FX-12.** Results are `f32`. In the result JSON an `f32` is written as the
  `f64` of the same value, in the shortest form that reads back as that
  `f64`, and always with a fractional part, as lasR writes it:
  418.4599914550781 for the `f32` nearest to 418.46
  (`summarise_grid_chunks`), 143.0 for a count of 143
  (`summarise_metrics_empty_chunks`). From 1e16 on and under 1e-4 a number is
  written with an exponent of a sign and at least two digits, as the driver
  of the reference writes it: `1e-05` (`defect_malformed_extrabytes`). Of two
  shortest forms equally near, the one whose last digit is even is written:
  835.8623657226562 for 835.86236572265625 (`summarise_all_metrics`). A
  number that is not finite is `null`, as lasR's JSON writes it, since JSON has
  no such number. This holds for every floating-point
  number of the result. In `summarise` the no-data of FX-11
  is −9999, as lasR writes it, and a chunk without core points gives `null`
  (ST-3): `summarise_metrics_one_point` gives a `z_sd` of −9999 to a chunk
  of one point, and `null` to a chunk without points.
- **FX-13.** A `rasterize` streams when all its metrics are among `max`,
  `min`, `count`, `z_max`, `z_min` and its `window` is not larger than `res`.
  These metrics skip the points the stage filter rejects.
- **FX-14.** `default_value` applies to the other metrics only, as in lasR: it
  is written in a cell that contains points of which none passes the stage
  filter. A cell without any point holds no-data.
- **FX-15.** A `window` larger than `res` makes each point count in every
  cell that the square of half side `h = (window − res) / 2` around it
  meets: the columns from `floor((x − h − xmin') / r)` to
  `floor((x + h − xmin') / r)` and the rows from `floor((ymax' − y − h) / r)`
  to `floor((ymax' − y + h) / r)`, clipped to the grid, so that a side of the
  square on a cell line takes the cell beyond it, and a point outside the grid
  counts only in the cells that its square meets. These are lasR's cells
  (`Grid::get_cells`): it truncates towards zero, but on a grid that includes
  the cells of the buffer. On the grid of the raster, truncation would put a
  buffer point that lies within `h + res` west or north of it in the first
  column or row (`rasterize_l_shape_window_queries`).

  The buffer need of a `rasterize` that cannot stream reaches every point of
  every cell that a chunk writes (DM-30). It is one number for the run, and
  holds on the four sides, whatever the edges:
  - `res` when the window is not larger than `res`, as in lasR;
  - `h + res` for queries and for rasters written per chunk (D138). The cells of
    the aligned core region need the points up to `h` beyond them. They reach
    beyond the core region by less than `res` where its edge is within a cell.
    Where its edge is on a cell line they reach beyond it by nothing or by a
    whole cell: DM-28 rounds halves away from zero, so for positive coordinates
    the window of a chunk that ends at 1020 has, at 4 m, the column from 1020
    to 1024;
  - `2h + res` for merged rasters of chunks made by file, by grid or by a split
    of a file (D142): the cells that DM-30 adds reach `h + res` beyond the core
    region at most, and their points `h` beyond that.

  A point exactly at the end of the need can count: with cells of 0.1 and 0.2,
  up to 480 of 12,800 points at `h + res` were computed to lie beyond the sum
  (1015.0 against 1014.6999999999999 + 0.30000000000000004), and none with the
  tolerance of EN-15. At the edge of the catalog nothing lies beyond, and
  nothing is lost. For a circle the need grows the radius, and the cells at its
  rim can miss points (D143). lasR reads the larger of `res` and `h`: with cells
  of 1 m, a window of 3 m and an edge at 1.25, the western chunk reads to 2.25
  and misses a point at 2.5 of the cell from 1 to 2, which it writes (V161).

### 7.4 Voxels and cells

The stages `sampling_voxel`, `sampling_pixel`, `sampling_poisson`,
`filter_grid`, `classify_with_ivf` and `sort` work on the points that their
filter matches. The others do not count, and stay as they are but for
`filter_grid`, which deletes them (EN-29). `sort` has no filter. Points that go
are marked (DM-10).

- **FX-17.** Voxels and cells lie on whole multiples of their size, from the
  origin of the coordinates and not from the box of the points, so that a point
  is in the same one whatever chunk reads it. A cell is that of DM-28 and DM-29:
  a point on a line falls in the cell east or south of it, here also on the
  outer lines of the data (V313, OQ-269). A voxel is `snap(x / r)`, `snap(y /
  r)` and `snap(z / r)`: a point on a side falls in the voxel east, north or
  above. `snap` is that of DM-29, its 10⁻⁶ being raised to 2⁻⁴⁹ of the quotient,
  the error of `f64`, where that is more, beyond 5 × 10⁸ voxels from the origin.
  Two voxels never count as one. A size that is not a finite number above 0 is
  an error, and so is one so small that a coordinate lies more than 2⁴⁰ voxels
  from the origin. The memory goes by the points and not by the box: up to 40
  bytes for each point and 60 for each voxel that holds one (`sampling_poisson`
  took 97 bytes for each point with a voxel to itself), two bits for each point
  of the cloud, and 48 more for each point where they lie so far apart that 128
  bits do not number the voxels between them.

  A chunk decides about its points as one chunk over all does when it has every
  point of the cells that count, whole, and not only up to the core region. A
  cell that holds a point of the core ends at most its size beyond it, and the
  voxels around it twice that. So these are the buffer needs of
  `sampling_voxel`, `sampling_pixel` and `filter_grid`, `res`, and of
  `classify_with_ivf`, `2 × max(res_x, res_y)`. A disc is grown by a distance
  (DM-23), and beyond its edge a corner is as far as the diagonal: for queries
  the needs are `√2 × res` and `2 × √(res_x² + res_y²)` (D340). With `res` alone
  the highest point of a cell of 4 m was another in one of 60 discs. `rasterize`
  differs on purpose: at the rim of a circle its cells can miss points, as in
  lasR (D143, FX-15).
- **FX-18.** `sampling_voxel` keeps one point of each voxel, and
  `sampling_pixel` with the method `random` one of each cell: the first in an
  order. With a `shuffle_size` of 0 or less it is the order of the cloud, and
  the points kept are lasR's. With any other it is a random order (D271): each
  point has a rank, made by SplitMix64 over the seed of the stage (EN-41) and
  its X, Y and Z, and the least rank is the first, equal ones in the order of
  the cloud. As many points stay as in lasR, but not the same ones. lasR
  shuffles pieces of `shuffle_size` points (V374), which saves time there and
  not here: with the default of 10,000 it goes through the points nearly as they
  lie in the file and in memory, and is quicker on one thread. That is no fault
  of the kernels: with a shuffle of all points it takes longer than they do. The
  buffer need is that of FX-17.

  For the rank each coordinate is rounded to a whole number of decimal steps of
  a hundredth of the first digit of the scale (0.0001 for scales of 0.01 and
  0.025), and counts as the shortest decimal of that. Two chunks thus give a
  point the same rank though they convert it to other scales or offsets, where
  the `f64` differ in their last bits: with offsets of 0 and 0.03 only 28,140 of
  200,000 points had the same `f64`. This holds when the conversion moves no
  point, the scales have three significant digits at most, the offsets are whole
  numbers of those steps, and offsets and coordinates are below 10¹² scales, as
  10,000,000 is with a scale of 0.00001. With other scales or offsets it still
  holds between chunks that have the same, and as a rule between those that
  differ in the offset alone, but not where offsets lie half a step apart, such
  as 1/32 at a scale of 0.01, for which 8,397 of 11,541 voxels kept the same
  point; beyond 2⁵³ steps the bits of the `f64` count.

  Then chunks that share a voxel keep the same point of it, and which points
  stay does not depend on how the run is cut. It can depend on it where a
  conversion loses something (DM-14, which warns of it): a rounded point has
  another rank, and may be in another voxel. In lasR it does in general (V315).
  The order of the cloud, and that of points at one place, is the same in every
  chunk (D345).
- **FX-19.** `filter_grid` keeps the point with the highest or the lowest Z of
  each cell, and `sampling_pixel` with `max` or `min` that with the highest or
  lowest value of `use_attribute`; of several with that value the first in the
  order of the catalog (D345), which in one chunk is lasR's. A value that is not
  a number is kept only where a cell has no number. `filter_grid` also deletes
  the points that its filter leaves out, as in lasR (OQ-272): of the 73,403
  points of `Topography.las` 2,578 remain with a filter for ground, all of class
  2. `sampling_pixel` keeps them. The buffer need is that of FX-17. The result
  does not depend on how the run is cut.
- **FX-20.** `sampling_poisson` looks at the points in the order of FX-18 and
  keeps each that is not nearer than `distance` to one kept before, in space:
  `(x − x')² + (y − y')² + (z − z')² < distance²` in `f64`, so that two at
  exactly the distance both stay. No two points kept are then nearer to each
  other, and none that went could stay beside them. In the order of the cloud
  the points kept are lasR's. In a random order their number is near that of
  lasR, 0.4 to 1.1 % from it at 3 m: any order gives a set that is full in this
  sense, but a scan in the order of the cloud gives a denser one (4,669 points
  of `Topography.las` at 5 m, where a random order gives about 3,740, and 3,732
  in lasR). The kernel gives the result of one point after the other with any
  number of threads. Whether a point stays depends on others at any distance,
  and across the edge between two chunks points can be too near. The buffer need
  is `distance` in the order of the cloud, as in lasR, and 5 times that in a
  random one; a run of several chunks in the order of the cloud gets a warning
  (D272). Two points at exactly the distance can also be a last bit nearer in a
  chunk of another offset, and one of them go there.
- **FX-21.** `classify_with_ivf` gives `class` to the points of a voxel when the
  26 voxels around it hold fewer than `n` points together. Those of the voxel
  itself do not count, as in lasR's code; its manual speaks of the points in 27
  voxels. The buffer need is that of FX-17: the voxels around a point
  reach up to `2 × max(res_x, res_y)` (lasR asks for half of it, V315).
- **FX-22.** `sort` puts the points in the order of cells of 50 m, converted to
  the unit of the CRS (V316, OQ-273), row by row from the north and in each from
  the west, those of a cell in the order of the cloud, as in lasR. It needs no
  buffer. It is no way to make files small: with LASzip 10 million points of a
  benchmark tile in the order of the file, which is one of tiles already, take
  52.3 MB, sorted 52.7, by cells of 10 54.5, by time 57.5 and shuffled 139.3;
  and `bcts_1` 2.23, 2.29, 2.44, 2.07 and 6.64 MB. It is worth its time for
  points in no order. A COPC file written by lasR has the same size whatever the
  order (67.3 to 67.4 MB).

### 7.5 Spatial indexes

The stages of phase 3 and later ask them what is near a point or inside a shape:
`lasr_algo::index`. In lasR these are the k-d tree of nanoflann,
`GridPartition`, `FastGridPartition2D` and `Grouper`.

- **SX-1.** There are three indexes: a k-d tree, in the plane or in space, which
  finds the nearest point, the `k` nearest, all within a radius, the `k` nearest
  within a radius, and how many are within a radius, up to a number at which it
  stops; a partition of the plane, which finds the points of a box, a circle and
  a triangle; and groups, the points of each cell of a raster (DM-29) or of any
  other key. They are built from the stored coordinates (DM-13) of all points or
  of those of a mask, and never find another. A stage with a filter (EN-29)
  builds its index of the points that match, so that `k` neighbours are `k` that
  match (V307).
- **SX-2.** Distances are computed on the stored integers, in steps of the finest
  scale, and not on coordinates (OQ-260). When the scales are equal or multiples
  of one another, the square of a distance between two points is exact up to 2⁵³
  steps, 94 km in steps of 1 mm: points at the same distance are at the same
  distance wherever the cloud lies, and `0.3` is three steps of `0.1`. A place
  that is no point of the cloud is given by its coordinates and is as near to its
  steps as `f64` allows. The points of a box are decided on coordinates (DM-16),
  those of a triangle, whose corners are points, on integers without rounding.
- **SX-3.** Circles and spheres are open, a point at the radius itself is
  outside, and boxes and triangles are closed, as in lasR (OQ-261). A point at
  the place of the query is found like any other: a point of the cloud is its own
  neighbour, or a duplicate with a lower number is in its place. A radius that is
  not above 0, and a place that is not a number, find nothing.
- **SX-4.** Points at the same distance are in the order of the points, and the
  first of them are among the `k` nearest. Points within a radius or a shape are
  given in the order of the points. No result depends on how an index was built
  or on the number of threads (EN-40).
- **SX-5.** Indexes are built and used on the pool of EN-18. A query writes into
  a buffer that its caller keeps. The memory of an index grows with the number of
  points alone, whatever their box and the number of cells, and is known before
  it is built (EN-13): at most 14 bytes a point for a tree in the plane, 18 in
  space, 18 for a partition and 42 while it is built, and 32 for groups while they
  are built.
- **SX-6.** No cloud that a file can hold makes an index slow for its size alone:
  any number of points on one spot, on a line, or in groups far apart. A partition
  whose points are in a few of its cells is a tree in their place. What a query
  finds still takes its time.

### 7.6 Noise

The stages `classify_with_sor` and `classify_with_ipf` give a class to the points
that `lasr_algo::sor` and `lasr_algo::ipf` find. The neighbours are the points
that match the filter, and only these are found (V301, V307). A point is no
neighbour of itself, and another at its place is one. Neither result depends on
the number of threads (EN-40). Both use the k-d tree of SX-1, and ask it from the
place of a point as it is stored, so that a point is at 0 from itself.

- **FX-23.** `classify_with_sor` takes the mean distance of each point to its
  `k` nearest neighbours in space, and finds the points whose mean is above that
  of all means by more than `m` of their deviations, that of a sample. The mean
  and the deviation are those of a chunk with its buffer, added up in the order
  of the points (D254). `m` is used as given, with its decimals (V349, OQ-311).
  Where there are fewer than `k` others the mean is over those there are, and a
  point that is alone is not found (V350, OQ-312). A `k` below 2 is an error of
  the stage, as in lasR. Beside the points it takes at most 34 bytes for each,
  and in each thread room for 2(`k` + 1) neighbours of 16 bytes, or for all
  points where there are fewer.
- **FX-24.** `classify_with_ipf` finds the points that have at most `n`
  neighbours nearer than `radius`, in the unit of the coordinates (D288); one at
  the radius itself is outside (D290). A radius that is not above 0 is an error,
  as in lasR. With a buffer of `radius` the result does not depend on how a run
  is cut. Beside the points it takes at most 20 bytes for each.

## 8. Stage catalogue

The phase is the one of the plan in which the stage is delivered. Parameters
are the JSON keys of appendix B and have the meaning they have in lasR unless
this document says otherwise.

| `algoname` | lasR function | Phase | Notes |
|---|---|---|---|
| `build_catalog` | internal | 2 | `type` must be `files` |
| `reader`, `reader_las` | `reader_coverage`, `reader_circles`, `reader_rectangles` | 2 | LAS, LAZ, COPC, EPT |
| `info` | `info` | 2 | Headers only |
| `summarise` | `summarise` | 2 | |
| `filter` | `delete_points` | 2 | |
| `edit_attribute` | `edit_attribute` | 2 | |
| `add_attribute` | `add_extrabytes` | 2 | |
| `remove_attribute`, `remove_attributes`, `keep_attributes` | `remove_attribute(s)`, `keep_attributes` | 2 | |
| `add_rgb`, `remove_rgb` | same | 2 | |
| `set_crs` | `set_crs` | 2 | Metadata only |
| `stop_if` | `stop_if_outside`, `stop_if_chunk_id_below` | 2 | |
| `nothing` | internal | 2 | For tests |
| `rasterize` without `connect` | `rasterize`, `chm`, `dsm` | 2 | |
| `write_las` | `write_las` | 2 | LAS and LAZ; COPC in phase 5 |
| `sort` | `sort_points` | 3 | Built |
| `sampling_voxel`, `sampling_pixel`, `sampling_poisson` | same | 3 | Built |
| `filter_grid` | `filter_with_grid` | 3 | Built |
| `triangulate` | `triangulate` | 3 | Vector output in phase 4 |
| `rasterize` with `connect` | `rasterize_triangulation`, `dtm` | 3 | |
| `transform_with` | `transform_with`, `normalize`, `hag` | 3 | Raster, triangulation or matrix |
| `load_raster` | `load_raster` | 3 | GeoTIFF only |
| `load_matrix` | `load_matrix` | 3 | |
| `focal` | `focal` | 3 | |
| `pit_fill` | `pit_fill` | 3 | |
| `spikefree` | `spikefree` | 3 | |
| `classify_with_sor`, `classify_with_ipf` | same | 3 | Built |
| `classify_with_ivf` | same | 3 | Built |
| `classify_with_csf` | same | 3 | Built |
| `classify_with_ptd` | same | 3 | Built |
| `local_maximum` | `local_maximum`, `local_maximum_raster` | 4 | |
| `region_growing` | `region_growing` | 4 | |
| `hulls` | `hulls` | 4 | |
| `svd` | `geometry_features` | 4 | |
| `neighborhood_metrics` | internal | 4 | |
| `write_las` with `.copc.laz` | `write_copc` | 5 | |
| `write_cog` | `write_cog` | 5 | |
| `write_lax` | `write_lax` | 5 | Optional |
| `write_vpc` | `write_vpc` | Deferred | Needs footprints in WGS 84 (OQ-12) |
| `write_pcd`, PCD reader | `write_pcd` | Deferred | |
| `aggregate`, `callback`, `xptr`, data-frame reader | same | Not planned | They run R or Python code |

lasR's `chm()` is an alias of `dsm()`: a raster of the highest Z. It is a
canopy height model only when the heights were normalised first, which needs
phase 3.

### 8.1 Phase 2 stages in detail

Traits. "Streams" says whether the stage can run in streaming mode here; this
is an execution detail and does not change results.

| Stage | Streams | Reads points | Buffer need | Result |
|---|---|---|---|---|
| `reader` | yes | yes | 0 | none |
| `info` | yes | no | 0 | none |
| `summarise` | without `metrics` | yes | 0 | `summary` |
| `filter` | yes | yes | 0 | none |
| `edit_attribute` | yes | yes | 0 | none |
| `add_attribute`, `remove_attribute(s)`, `add_rgb`, `remove_rgb` | yes | yes | 0 | none |
| `set_crs` | yes | no | 0 | none |
| `stop_if` | yes | no | 0 | none |
| `nothing` | when `stream` is set and `loop` is not | when `read`, `stream` or `loop` is set | 0 | none |
| `rasterize` | under FX-13 | yes | FX-15 when it cannot stream | `rasterize` |
| `write_las` | yes | yes | 0 | `write_las` |

- **ST-1.** `reader`. One reader may hold circles and rectangles, each query
  tested against its own shape (DM-22). lasR's parser accepts such a reader,
  its builders never write it, and lasR tests every rectangle that follows a
  circle as its inscribed circle (V45, `hw_reader_circles_and_rectangles`).
  Its filter follows EN-29 and 7.2. `reader_las` is an old name of
  `reader`.
- **ST-2.** `info`. Prints, per chunk, once for the pieces of one that the
  automatic split cuts (EN-12), a description of the source in the layout of
  lasR's: the lines `Source`, `Size`, `Extent`, `Points`, `Area`, `Density` and
  `Coord. ref.`, for a COPC file the depths of its octree (VF-3), then the
  schema, one line per attribute with its name, type and description. The
  source of a chunk is the first that it owns points of, or else the first that
  it reads. Extent, count and CRS are those of the catalog, for a file of a VPC
  what the VPC says, whatever the filter, the queries and the depth limit of
  the reader; `Points` and what follows from it are `not known` for a dataset
  of EPT that does not give its count (D95), and `Source` is `EPT` for one. The
  values are this engine's: the CRS line is of the CRS at the place of the
  stage (DM-37, DM-39) and holds the name the WKT gives (read, or from the EPSG
  table, DM-40), or the EPSG codes when no WKT is known (lasR's name comes from
  GDAL), `not known` without either, and `none` without a CRS. The unit of
  lengths is `m`, `ft` or, where the CRS gives neither, `units` (OQ-224). The
  schema is that of the source with what the stages before `info` did to it,
  whatever the run decodes of it (EN-11), and lists the attributes of DM-2
  (lasR also lists its internal `flags`, V275). A point counts as the bytes of
  its attributes and one for its flags. The lines of the depths give the number
  of levels, and for each level from 0 its points, its nodes that hold points
  (V278), the spacing (that of the root, halved at each level), its points over
  the area of the file, and those of it and of all levels above it over that
  area. They come from the hierarchy, which a run that has the points read for
  nothing else reads for them. The text of the pieces of a chunk is printed
  with the first piece that comes to `info`: those that a `stop_if` stopped, or
  that failed under `--keep-going`, print none. An `info` behind a stage that
  left no point prints all the same, although EN-46 skips the stages behind it:
  its text is of the source, whose schema and count do not depend on what a
  filter left (V277). Under this command line the text goes to standard error
  (CL-2, V23). `info_example` keeps lasR's text for reference only.
- **ST-3.** `summarise`. Counts core points only, after the stage filter. Its
  result holds `npoints`, `nsingle`, `nwithheld`, `nsynthetic`;
  `npoints_per_return` and `npoints_per_class` as arrays of `[key, count]`
  pairs; `z_histogram` and `i_histogram` as arrays of `{bin, count}` objects
  for the bins that hold points, where `bin` is the integer index
  `floor(value / width)`, not a value (`summarise_negative`); `crs` as
  `{wkt, epsg}`: `wkt` is the WKT read; for a CRS known only by one code
  (GeoTIFF keys, `set_crs` by code, EPT `srs`), the WKT of the EPSG table
  (DM-40); empty when no WKT is known: a code that the table lacks, a
  horizontal and a vertical code, user-defined keys (V30); `epsg` is, for a
  CRS read as a WKT, the code of its root object (of the source CRS for a
  `BOUNDCRS`, DM-36), or 0 when it has none (0 for a compound CRS without a
  root code, `crs_wkt1_compound`), as in lasR, or for a root code of another
  authority than EPSG (lasR reports it, V62), or the code `set_crs` gave
  with it (DM-37); for a CRS known only by codes, that code, never one read
  from the WKT of the EPSG table (DM-40): the code `set_crs` gave or the
  horizontal code of EPT `srs` (a compound code for a compound CRS), or,
  from GeoTIFF keys, the code that the rows of DM-36 give, else 0: key 3072
  when it holds a code; 0 for a projection of user-defined keys (key 3072
  holds another value than 0 that is not a code, or key 1024 is 1),
  whatever key 2048 holds; else key 2048; the vertical key 4096 not
  changing it (lasR reads key 3072 only, V22, and reports 32767, V41);
  `area`, the sum
  of the areas of the core regions of the chunks processed (DM-19: for a
  circle that crosses the catalog box, the area of the whole disc, as in
  lasR since v0.23, `reader_circles`; for a circle whose core region is its
  clipped box, the area of that box, `reader_circles_covering`; D23;
  which chunks count, D192); `density`, `npoints / area`;
  `pulse_density`, the first returns over `area`, both 0 when `area` is 0,
  as in lasR; and, with `metrics`, an object with one array per metric
  holding one `f32` per chunk whose area counts (D192), in chunk order,
  empty when none counts (lasR then gives `null` for the object, V148). A
  chunk without core points, emptied by a filter or a stage or holding
  buffer points only, gives 0 for a metric whose function is `count` and
  `null` for the others, as lasR since v0.23 (lasR issue 249;
  `summarise_metrics_empty_chunks`, `summarise_metrics_buffer_only`,
  `summarise_metrics_emptied_chunk`). The arrays then line up with the
  chunks that count: the chunks of the plan but those stopped by `stop_if`
  (EN-47). This is D25, which replaced the choice of draft 4, no value for
  a chunk without core points (V36).
- **ST-4.** `edit_attribute`. Sets the attribute of the matching points to
  `value`, stored unscaled, rounded and clamped to the storage type. A
  missing attribute is an error in both modes, as in lasR since v0.23 (lasR
  issue 243, `edit_attribute_missing`; until then lasR ignored it in loaded
  mode); `X`, `Y`, `Z` are refused. lasR truncates
  `value` to an integer first; this engine does not (V17). A flag is set by a
  value that does not round to 0, a negative one included as in lasR, and
  cleared by another. Opaque bytes (DM-3) have no value, and editing them is an
  error. A value that the storage type holds but the field of the output format
  does not (a return number of 20 in format 6) fails when the point is written
  (IO-25).
- **ST-5.** `add_attribute`. Refuses a name that is an alias (DM-5), whether
  the points have its attribute or not (V231), and a name that exists already
  with another type, scale, offset or description, as in lasR, whether a source
  or an earlier stage made it; an attribute identical to an existing one is
  accepted and changes nothing, as in lasR (`add_attribute_twice`,
  `add_attribute_conflict`, `add_attribute_conflict_source`). Since v0.23
  lasR's message asks to remove the attribute first (lasR issue 332). Types are
  those of lasR's builder.
- **ST-6.** `remove_attribute(s)`. Unknown names are ignored, as in lasR, with
  one warning for each stage (D341, V365): it lists the names, of `keep` too,
  that no source has and no earlier stage adds, the first 10 of many. Where the
  name is that of a descriptor whose attribute is carried under another (DM-3),
  it gives that one; else, for an alias (DM-5), the full name, if the points
  have the attribute there. It goes by the headers that the plan reads anyway,
  those of every source that a chunk reads; when no chunk reads one and not
  every header is known, nothing is said. A name that may be of a descriptor
  that was not read is an error (D210). Removing `X`, `Y` or `Z` (`x`, `y`, `z`)
  with `name` or `names` is an error at plan time, as in lasR. `keep` keeps `X`,
  `Y`, `Z` in addition to the names given. Removing a flag clears that flag
  only; lasR removes every flag stored in the same byte (V17).
- **ST-7.** `add_rgb` does nothing when `R`, `G`, `B` exist; otherwise it adds
  those that are missing as `u16` with a scale of 1 (lasR adds 16-bit signed
  integers with a scale of 0, V38).
- **ST-8.** `rasterize`. Cells are computed from the points of DM-32 or
  DM-33; a `.vrt` output follows IO-58. An output with another extension than
  `.vrt`, `.tif` and `.tiff`, in capitals or not, is refused before the run
  (V353, OQ-316), and so is a raster that a GeoTIFF cannot hold. The raster of a
  run is not written when `stop_if` stopped every chunk before the stage
  (OQ-315), nor when a chunk failed in a run that keeps going and no other gave
  a value: an earlier file stays under the name then, and a warning says that
  none was written, as for ST-9.
- **ST-9.** `write_las`. Follows 5.4, 5.5 and 5.10. No file is created for a
  chunk without core points (V35), nor for one of which the condition of the
  stage leaves no point (V253). The file of a run is written also when no chunk
  gave it a point, with 0 points (V254, D237), with two exceptions, in which an
  earlier file stays under the name and a warning says that none is written: when
  no chunk comes to the stage, since `stop_if` stopped every one before it
  (EN-47) or the query meets no source, which the plan says; and when a chunk
  failed in a run that keeps going (EN-44), since the points may be missing for
  that alone. Points marked as removed are not written, with `keep_buffer`
  neither. The points of a chunk are written in the order in which they are read
  (FX-16, EN-26), those of a COPC file by the keys of its nodes (V283, OQ-234).

### 8.2 Filters of the cells of a raster

`lasr_algo::focal` and `lasr_algo::pit_fill` are functions of one band. The
stages that call them are parts of phase 3.

- **ST-21.** `focal`. The window of a cell is every cell of the raster whose
  centre is at most `size / 2` from its own, itself always among them, `size`
  being in the unit of the coordinates: `(rows × res)² + (cols × res)² ≤ (size /
  2)²`, each side rounded to `f32` as in lasR (OQ-266). lasR shrinks some
  windows to their centre (V295). Cells without data, or that hold NaN, are left
  out, and what lies beyond the raster is not there; a cell gets a value when
  its window holds one, so that `focal` fills cells without data. `fun` is
  `mean`, `sum`, `min`, `max` or `median`, the mean of the two values in the
  middle for an even number. Sums are added in `f32`, row by row from the north
  and each row from the west, whatever the threads (EN-21, EN-40). Of 0 and −0,
  `min` and `max` give the one that comes first in that order, and for `median`
  −0 is the smaller, whose sign lasR leaves to its sort. A result that is not a
  number is no data. A `size` below 0 is an error, and one of 0 gives the raster
  (V309). The need of EN-15 is `Window::reach` cells: the most columns that a
  window goes from its centre.
- **ST-22.** `pit_fill`. A port of `chm_prep` (St-Onge, 2008) with the parameters
  of lasR, sizes in cells. A cell whose Laplacian over a window of `lap_size` is
  above `thr_lap` (a cavity) or below `thr_spk` (a spike), and every cell within
  `dil_radius` of one, gets the mean of the nearest heights to the west, east,
  north and south that are not themselves to be filled, up to 20 cells away and
  weighted by the inverse of the distance, and then the median of a window of
  `med_size`. The others keep their value.
  - Steps are computed in `f32` in lasR's order, and equal its results bit for
    bit but for V310 to V312, and the sign of a median of zeros, of which −0 is
    the smaller here.
  - A cell without data counts as −99,999 in the Laplacian. So a lone one is
    filled, and heights beside a larger gap or the edge of the data are filled
    from cells without data, which gives no data: the data loses its edge there,
    as in lasR (OQ-264): a line of cells with a `dil_radius` of 0, and far more
    with a larger one, more than half of `MixedConifer.las` at 1 m with 2. The
    documentation of the stage must warn of it, above all at `dil_radius`. An
    infinity is no data.
  - The first cells whose window fits the raster, and the last row and column,
    are treated apart, as in lasR. The stage therefore gives it the window of
    DM-30, whose cells beyond the grid hold no data, as lasR does: on
    `MixedConifer.las` its results are those of `chm_prep` with 3 cells more on
    each side, and not those without.
  - The need of EN-15 is at most `Parameters::reach` cells: half of `med_size`,
    20, `dil_radius`, and half of `lap_size` rounded up; 23 for the defaults,
    where lasR takes 3 (V311).
  - `lap_size` and `med_size` of 0 are errors (V312).

### 8.3 Phase 3 stages: what they need of a run

The kernels are functions of `lasr-algo` with requirements of their own. This
section says what the stages around them read, wait for and refuse. None of
them can stream but `load_matrix`, `transform_with` a matrix and a `sort` that
does nothing, which need no more than a batch, and a `load_raster` that nothing
takes. A stage that makes a product of a chunk for another, or takes one, needs
the chunk loaded, also a `rasterize` that would stream alone. All read points but
`load_raster`, `load_matrix`, `focal` and `pit_fill`. Their buffer needs are
lasR's (`need_buffer`), but for the filters of cells, whose needs are in their
own requirements, and where the table names another.

| Stage | Buffer need | `connect` names | Product |
|---|---|---|---|
| `sort` | 0; without `spatial` it streams | | none |
| `sampling_voxel`, `sampling_pixel`, `filter_grid` | `res`; for queries √2 × that (FX-17) | | none |
| `sampling_poisson` | 5 × `distance`; `distance` in the order of the cloud (D272) | | none |
| `triangulate` | 20 m | | triangulation |
| `rasterize` with `connect` | `res` | a triangulation | raster, one band |
| `transform_with` | a cell of the raster; 0 for the others | a raster, a triangulation or a matrix | none |
| `load_raster` | 0 | | raster, one band |
| `load_matrix` | 0 | | matrix of the run |
| `focal`, `pit_fill` | by their windows | a raster | raster |
| `spikefree` | 20 m | | raster, one band |
| `classify_with_sor` | 10 m | | none |
| `classify_with_ipf` | `radius` | | none |
| `classify_with_ivf` | 2 × the larger of `res_x` and `res_y`; for queries 2 × √(`res_x`² + `res_y`²) (FX-17) | | none |
| `classify_with_csf` | 5 × `cloth_resolution` | | none |
| `classify_with_ptd` | 30 m | | none |

- **ST-10.** Connections. `connect` holds the `uid` of an earlier stage whose
  product has the kind of the table above; any other is an error at plan time
  (EN-10) that names both stages. The need of a stage is added to that of the
  stages it reads from (EN-15): a raster of 1 m from a triangulation asks for 21
  m. lasR takes the largest need alone, and none for `transform_with` a raster,
  so that a point on a cell line at the edge of a chunk can have its cell in the
  neighbour's window. The fixed needs, 20, 2, 10 and 30, are metres and are
  converted to the unit of the CRS, 65.6 feet for 20 m; a CRS without a known
  unit counts as metres (D253). With a geographic CRS they become degrees of
  longitude, for both axes: one is 111,320 m times the cosine of the latitude
  farthest from the equator, 89 degrees at most, in the box of the sources, or of
  the queries where those reach less far (D309). Another angular unit, as grads,
  counts as degrees. lasR takes the bare numbers.
  Needs that come from a parameter are in the unit of the coordinates, as the
  parameter is. Of a raster with several bands `focal` filters each,
  `transform_with` reads the first, and `pit_fill` is an error at plan time, as
  in lasR but for the time.
  The bands of a raster that is made out of another have the names of the bands
  of that one, as in lasR.
- **ST-11.** `triangulate`. Triangulates the points that pass its filter, those
  of the buffer included, in x and y (QR-13). `max_edge` of 0 keeps every
  triangle, a positive one those whose longest edge is shorter, a negative one
  those whose longest edge is longer than its absolute value, as in lasR. Of
  several points at one place one counts (OQ-249). A chunk with fewer than three
  places, or with all of them on one line, has no triangulation; that is no
  error, and ST-12 and ST-13 say what follows. No noise is added to the
  coordinates (V296). `use_attribute` names what is interpolated, `Z` by
  default. An `output` is an error until phase 4.

  When a place is sure, for ST-12 and ST-13. A chunk knows the points of its
  region, the core with the buffer. A shape in the plane is *covered* when the
  part of it that lies within the box of the catalog lies within that region: a
  side of the region at or beyond the box of the catalog bounds nothing, and a
  run of one chunk over the whole catalog covers everything. A place is sure
  when points that the chunk did not read could not change its value, or its
  lack of one:

  - in a triangle, kept by `max_edge` or not: when the circle through its
    corners is covered;
  - outside the hull, for no value (ST-12): when it lies beyond a side of the
    hull whose outer half plane is covered. No triangle of all points then holds
    it;
  - outside the hull, for the value of the nearest vertex (ST-13): when besides
    that the circle around it through this vertex is covered;
  - in a chunk without a triangulation: when the whole box of the catalog is
    covered.

  All of these can be told from the chunk alone, and err only by calling a place
  not sure. The points and the shapes have the coordinates of the stage; the
  region of the chunk and the box of the catalog have those that were read.
  Behind a matrix that keeps distances in x and y a shape is taken back first,
  by the inverse of all matrices before the stage: a circle stays one of its
  radius, a half plane stays one. The radius, and what a half plane covers, is
  taken larger by √2 steps of the coordinates for each matrix, by which points
  are rounded. Behind any other matrix, which D251 lets pass for a run of one
  chunk alone, no shape stays what it is: a place is then sure when the whole
  box of the catalog is covered, and else not. One warning for the run counts
  the cells and the points, each in the chunk that writes or owns it, that are
  not sure, and names the option `buffer` (D250, D252).
- **ST-12.** `rasterize` with `connect`. The value of a cell is interpolated in
  the triangle that holds its centre, in `f64`, and rounded to `f32`; a cell
  whose centre is in no triangle that is kept, or whose chunk has no
  triangulation, is no data, and counts in the warning of ST-11 when that is not
  sure. `window`, `method` and `default_value` have no meaning here and are
  errors.
- **ST-13.** `transform_with` a raster or a triangulation. `operator` is `-`,
  `+` or `=`. The value goes to Z, or to `store_in_attribute`, which `=` needs
  and which must be an attribute of type `i32` or `f64`, as in lasR. An `i32`
  attribute of scale 1 first gets the scale of Z, as in lasR; `hag()`, which
  adds `HAG` so, relies on it, and without it heights would be whole metres. On
  `Topography.las` the scale of `HAG` becomes 0.00025. The value is rounded and
  clamped to the storage type, as in ST-4. A point outside the triangulation
  takes the value of the nearest vertex, or of the nearest cell that has one
  (D250), of equally near ones that of the smaller X, then Y (D287), and so does
  every point of a chunk that has a ground point but no triangulation (V336); in
  a hole that `max_edge` leaves it has no value. Points that are not sure
  (ST-11) are counted in a warning; with a raster, a point
  that takes the nearest cell is sure when the circle around it through the
  centre of that cell is covered by the cells that the chunk has, those beyond
  the raster of the run not counted. A chunk without any ground point gives no
  value. A point without a value is deleted by `-` and `+` and left as it is by
  `=`, as in lasR, and the number deleted is a warning, which for a chunk
  without any ground point also names the chunk. `bilinear` interpolates between
  the centres of four cells, its weights divided by the sum of those of the
  cells that have a value; without it the value is that of the point's own cell.
  `Z` is the only coordinate that it changes, so ownership (DM-21) does not
  move. A point whose cell lies outside the raster of its chunk, as one outside
  the declared box can (DM-24), is like one in a cell without data; of a raster
  file that cell is read (D346).
- **ST-14.** `transform_with` a matrix, of 16 numbers in rows. With `check`, a
  matrix whose rotation is not orthonormal within 10⁻⁶, or that mirrors, is an
  error at plan time, as in lasR. Coordinates are computed in `f64` and rounded
  to the step of the file; lasR cuts them off (V297). The offsets are
  transformed too, the scales stay. A coordinate that does not fit `i32` is an
  error. What may follow is D251: stages of points, whose neighbours the buffer
  still holds when the matrix keeps the distances in x and y. One that tilts
  does not, nor one that scales or shears, which `check` false lets pass: after
  it a stage with a buffer need is an error at plan time unless the run has one
  chunk. In a run that has such a stage, or one of a raster behind the matrix,
  no chunk is split (EN-12), so that a run that begins with one chunk keeps it.
  A raster or a triangulation that a chunk made before the points were moved
  cannot be taken after it, for its coordinates are the old ones: an error at
  plan time (OQ-321). The last row of the matrix is `0 0 0 1`, or it is an
  error at plan time, whatever `check` says (V360). Behind a matrix the area of
  `summarise` is that of the moved points (D324), and the cells of a raster
  count in the estimate of a chunk (EN-24) over the box around its moved core
  region. The grid of such a raster is that over the box around the moved
  bounds of the run, whose corners take the lowest and the highest Z of the
  sources; when these are not known and the matrix tilts, the raster is an error
  at plan time. A cell is written when a point of the core counts in it, for the
  box also holds places beside the region, and the cell of a point goes by its
  new coordinates, not by those of its source (DM-29). A query of a circle has
  no mask then.
- **ST-15.** `load_raster` gives the cells as the file has them, on the grid of
  the file (V298, D258), and points are looked up in that grid. DM-26 to DM-28
  know one grid for the rasters that a run makes: when the cells of the file are
  not square, or do not lie on multiples of their size, a stage that makes a
  raster out of it (`focal`, `pit_fill`) is an error at plan time in version 1.
  A file that meets no chunk is an error at plan time, as in lasR; a cell beyond
  the file is no data, and so is a NaN for a stage that takes a value (D321).
  `band` is the only band read, counted from 1, and one that the file does not
  have is an error at plan time. The cell of a point is found as in DM-29, on the
  lines of the file. The CRS of the file is not converted, and one that differs
  from that of the points, where the raster is taken, is a warning. They differ
  when both have a horizontal EPSG code and it is not the same, else when their
  kind or their unit is not: a raster has keys and a point cloud often a WKT, and
  texts tell nothing (DM-39). A file without a CRS is not compared. The file is
  an input of the run, which no output may replace (EN-35).
- **ST-16.** `spikefree`. The surface is that of AL-9, over the points of the
  chunk that pass the filter, those of its buffer included: the highest point of
  each cell of a coarse grid goes in first, as in lasR, and then all from the
  highest to the lowest, in `f64`, those of one height by a number that mixes X
  and Y (D308); lasR compares them in `f32`, which fails for some files (V340),
  and leaves the order of equal ones to its library. Cells are sampled at their
  centres. A `freeze_distance` of 0 adapts it to the density, as in lasR. The
  coarse cells and those of the density lie over the box of the whole run, in
  every chunk (D306), whose south and east edges belong to the last row and
  column (D325). The buffer need is 20 m, not lasR's 2 (D307).
- **ST-17.** `classify_with_sor`, `_ipf` and `_ivf`. The neighbours are the points
  that pass the filter, and only these get the class (EN-29, V301). The mean and
  the deviation of `sor` are those of a chunk with its buffer, as in lasR
  (OQ-254).
  - The class of `classify_with_ivf` is checked as that of `edit_attribute`: a cloud
    without `Classification` is refused before the run.
  - `class` is a class from 0 to 255, 18 by default; another is an error at plan
    time, and so are a `k` below 2 and a `radius` that is not above 0 (FX-23,
    FX-24). A run whose points have no classification is refused before it reads
    a point.
  - The points of the buffer are neighbours, and are judged like the others, so
    that a later stage finds them as the chunk that owns them leaves them.
  - With the buffer of `ipf`, `radius`, each point of a chunk has all neighbours
    that count, and the classes are those of one chunk. With less, as with
    `independent_files`, points at the edge of a chunk have too few, and more of
    them are found.
  - The 10 m of `sor`, converted to the unit of the CRS (D253), hold the `k`
    neighbours of a point but where it is sparse: there the ones that are found
    are farther, or fewer (D292), and the point is found sooner. The threshold is
    that of the chunk with any buffer, so that points near it have another class
    when the chunks are others, those of an automatic split included (D329).
    The run warns of such a split (EN-12, D333).
  - A run with an `ipf` of another radius than 1 warns once, at its first such
    stage, that lasR looks as far as the square root of the number (D288).
- **ST-19.** `classify_with_ptd`. Points of `class` that pass the filter are set
  to 1 first, and no others (V300). Ground gets `class`, class 9 included, and
  outliers class 7, as in lasR: of the 3,897 points of class 9 of
  `Topography.las` 46 keep it. The first seed is classified like the others,
  which lasR forgets (V335). `spacing` is a length: triangles whose longest edge
  is shorter are not refined. OQ-257 has its random numbers.

  The ring of virtual points (AL-10) lies `buffer_size` around the points of the
  chunk, in the unit of the coordinates; without that key 30 m, as the need of
  the stage, converted by the CRS where the stage stands (D253, D309, V346). The
  other lengths are in the unit of the coordinates. A point is an outlier when
  it stands out by more than 0.75 m, converted by the unit of the heights there:
  that of the vertical CRS where it is known (DM-36), else that of the
  coordinates, else metres (D342, V346). A plan warns once when the unit of the
  heights is known for the first source and for another one whose header the
  plan has, and differs by more than 10⁻⁵, unless a `set_crs` stands before the
  stage; a source that does not say its unit is no reason. The parameters are
  taken in single precision, as lasR reads them, and those that AL-10 does not
  allow are refused at plan time. So are a pipeline that removed
  `Classification` before, and geographic coordinates: the CRS of the points
  where the stage stands counts, that of the first source or of a `set_crs`
  before it (D343). Without a CRS they count as metres. A `rotation` that is not
  0 gives a warning, since it changes nothing.

  Every chunk has a triangulation of its own, over its core and its buffer, as in
  lasR and as D256 has it for `classify_with_csf`, so that classes differ along
  the edges of chunks, and here and there within: in chunks of 100 m with the
  buffer of 30 m 183 of the 73,403 points of `Topography.las` are ground or
  outliers in one only, and which of the two they are differs on 1,022
  (`docs/benchmarks.md`). This comes with the method and not from this program:
  lasR in chunks differs from lasR on the whole in 183 points too. Of points of
  one cell at one height the first in the order of the catalog counts (AL-10,
  D345), whichever source a chunk reads first and for any number of threads, so
  that chunks by file do not take two of them where one chunk takes one. A run
  that is stopped (EN-45) ends the triangulation within some milliseconds, or
  the time of a sort. The run warns when the automatic split cuts a chunk (EN-12,
  D333).

  The estimate of a chunk (EN-13) has the memory of AL-10, by the declared box of
  its sources; what the points as they are take beyond that is counted before the
  triangulation is made (EN-24).
- **ST-20.** `sort` with `spatial` false changes nothing, as in lasR. The cells
  of a spatial sort have sides of 50 m, converted to the unit of the CRS as in
  D253: 164.04 feet, where lasR has 15.24 (V316, which P3c-1a writes). A stage
  after it sees the new order; ordinals (EN-21) are those after the sort. The CRS
  is the one that the points have at its place, after a `set_crs` before it.
- **ST-23.** `sampling_voxel`, `sampling_pixel` and `sampling_poisson` have the
  seed of their place (EN-41), and `sampling_pixel` with `max` or `min` reads an
  attribute that a cloud lacks as 0, with the warning of DM-6. In the order of
  the cloud `sampling_poisson` has the warning of D272 when more than one chunk
  comes to it.

### 8.4 Triangulation

`lasr_algo::delaunay` triangulates the points of a cloud for `triangulate` and
for the stages that use its result, on the exact tests of `lasr_algo::plane`.
The stages are parts of phase 3.

- **AL-1.** The triangulation is the Delaunay triangulation of the X and Y of
  the points as they are stored, and depends on the set of these places alone:
  not on the order of the points, the threads or the chunk (EN-40). Every test
  is exact, on whole numbers, for every `i32`. Of points on one circle, whose
  triangulation is not unique, the first by X and then Y counts as lying a
  little inside, so that such points are cut into a fan from the first
  (D281). lasR moves every point at random instead (V296). Where the scales of
  X and Y differ the circles are those of the coordinates, their ratio rounded
  to 22 binary digits; scales of which one is 2²² times the other or more are an
  error (D282).
- **AL-2.** Of several points at one place one is a corner of triangles: the
  highest, and of these the first of the cloud (D249). The others can be asked
  for. No triangle is flat, and points along a straight border are on the hull.
  Fewer than three places, and places on one line, give no triangulation, which
  is not an error. More than 715,827,882 points are one.
- **AL-3.** A triangle of the points of a region is one of all points when its
  circle lies within the region: a function says so, and says no when less than
  a step of the scale is missing. The need of EN-15 does not ensure it: beside
  gaps wider than the buffer, and along the edge of what was read, triangles can
  differ from chunk to chunk (D283); ST-11 says when a place is sure.
- **AL-4.** The value at a place is that of the plane through the corners of the
  triangle that holds it. A place given by coordinates is rounded along each
  axis: to a whole step of the scale when it lies as near to one as `f64` can
  tell, and else to 1/65536 of a step. The coordinates of a point so give the
  place of the point, and its value, as long as `f64` tells the steps apart: 4ε
  times the coordinate and the offset together, ε being 2⁻⁵², is below a quarter
  of a step, as it is for 9,000,000 m down to a scale of 7 × 10⁻⁸. A place meant
  to lie on a side that is not along an axis can come to lie beside it by that
  rounding, with a value that differs as little. On a side the value depends on
  the two ends alone and at a corner it is the value there, so that it is the
  same to the last bit in both triangles and in every chunk that has the
  triangle. Of several triangles that hold a place, that of the smallest corner
  by X and then Y is told, then of the smallest second and third corner, as in
  D287. Where some triangles do not count (`max_edge`), a place has a value when
  one of those that hold it, borders included, does. With a `max_edge` above 0
  the triangles count whose longest side is shorter, with one below 0 those
  whose longest side is longer than its amount, and with 0 all, as in lasR.
- **AL-5.** The memory is known beforehand (EN-13): 72 bytes for each point while
  the triangles are made, 60 of which stay, and at most 2 more to find places.
- **AL-6.** `lasr_algo::delaunay::incremental` takes points one after the
  other, for `classify_with_ptd` and `spikefree`. Its first two triangles make
  a square with its corners at the ends of the numbers that can be stored, on
  the tests of AL-1. Without frozen triangles, its triangles without a corner
  of that square are those of AL-1 whose circles hold none, whatever the order
  of the points: what is missing are slivers along the hull, less than a step
  wide on sides of up to 92,000 steps, unless the points lie near a corner of
  the range (OQ-280). Such a corner has no height, and a place in a triangle
  with one has no value. A point at a place that is taken is told and left out,
  so that the first to come stays, and one whose X or Y is the least or the
  greatest `i32` is refused.
- **AL-7.** A triangle can be frozen, for good. It then stays as it is: a point
  in it or on one of its sides is refused (OQ-279), and its sides are not
  turned. Between two triangles that are not frozen the far corner of one never
  lies in the circle of the other. The result then depends on the order of the
  points, which the caller fixes with no two that tie (OQ-281). An insertion
  ends: it turns fewer sides than there are vertices, frozen triangles or not.
  With frozen triangles neighbouring chunks can differ, and nothing says which
  triangles are sure, as AL-3 does without them. The caller puts in a subset
  spread over the ground first, in mixed order: points sorted by their places
  alone can take a time that grows with their square.
- **AL-8.** The triangulation says of a place whether its triangle may have
  changed since a given number of vertices, and never says no when it has. A
  stage that goes over the points in passes leaves out those for which nothing
  changed since the start of the pass before, which gives the result of going
  over all of them, whatever the size of the cells in which the changes are
  noted. The memory is known beforehand (EN-13): at most 156 bytes for each
  point, of which 64 are for the cells.
- **AL-9.** `lasr_algo::spikefree` gives the surface of `spikefree` as heights
  at places or at the centres of the cells of a grid. First goes in the highest
  point of each square cell of 20 × `freeze_distance`, at most 10 and 10 when
  `freeze_distance` is 0, in the unit of the coordinates. Then all points go in
  from the highest to the lowest, and points of one height by a number that
  mixes X and Y, the least first (D308): SplitMix64 of X · 2³² + Y, both as
  stored, as 32 bits, mirrored where the scale is below 0. No two places have
  one number, so that X, Y and the place in the cloud decide nothing more, and
  the surface is a function of the set of points. The mix is a part of the
  result and does not change. Points stored with another scale or offset have
  other numbers, and those of one height another order, so that the chunks of a
  run need one scale and one offset. The first ones go in by that number alone,
  as any order gives the same triangles there. So neither flat ground nor a
  slope goes in sorted by place where the points are far apart, which would take
  a time that grows far faster than the points (AL-7). A slope still does on a
  regular grid without noise with very many points in one cell. A point whose
  triangle has no side longer than `freeze_distance` and three corners at least
  `height_buffer` above it freezes the triangle and is left out. Heights are
  compared in `f64`; both parameters are rounded to `f32`, as in lasR. With a
  `freeze_distance` of 0 the longest side is 1.96 × s + 1.42, where s is 1/√d
  for a density d of the points in the cell of 5 by 5 around the point, and 10
  where d is below 0.05, as in lasR. Both kinds of cells lie over the box that
  the caller gives, that of the run, or over that of all its points, those of a
  mask included: from the whole numbers at or before its south-west corner, and
  a point on its south or east edge is in the last row or column (D306, D325).
  The points go in on one thread; sorting them and filling the cells use all. At
  most 284 bytes are held for each point (EN-13), those of AL-8 included.
- **AL-10.** `lasr_algo::ptd` finds the ground for `classify_with_ptd`, step by
  step as lasR: the lowest point of each cell of `spacing` is a candidate; the
  lowest candidates of the cells of `res`, in two grids half a cell apart, are
  the seeds; around them lies a ring of virtual points, whose places are random
  numbers (D257); then the candidates are looked at from the lowest on, pass
  after pass, and those near the plane of their triangle go in at once; at last
  the vertices far from a plane through those around them become outliers.
  Points at one height come in the order in which libstdc++'s `std::sort` leaves
  the candidates of all cells (D286). The result does not depend on the number
  of threads, nor on the order of the points but for those in one cell of
  `spacing` at one height, of which the first counts, as in lasR. How far a
  vertex must stand out is a parameter, 0.75 where none is given. Such a point
  can matter far beyond its cell: `Topography.las` has 7 of them at a `spacing`
  of 1, and with its points in another order 2,659 classes differ. A side of the
  ring has at most 1,000 virtual points. Without a ring (`buffer_size` 0) points
  beyond the seeds are not ground, and a `spacing` of 0 is an error, as in lasR.
  A point whose X or Y is the least or the greatest `i32` is not ground. Where
  no point lies on a side of a triangle, and lasR leaves out no cell that
  matters (V322), the classes are lasR's (V344, D320). On points
  that lie at regular places many do, and more ground points differ than the 1 in
  1,000 of D320, though the ground is as good. A caller can stop it. The memory
  is known beforehand (EN-13): at most 301 bytes for each candidate, of which
  there is one in a cell of `spacing`, and for 4,000 virtual points, or 24 bytes
  for each point and 8 for each candidate where that is more. The 45,243,335
  points of a benchmark tile of 1 km² so take 4.8 GB at 0.25 m, not the 13.6 GB
  of as many candidates.

  For users of the stage: which ground points are taken for outliers is partly
  chance, in lasR as here, and moves the surface through the ground points by
  some centimetres on average and by up to some metres at single places, in no
  direction (`docs/benchmarks.md`).

### 8.5 The cloth of `classify_with_csf`

`lasr_algo::csf` finds the ground among points, and the stage around it sets the
classes. Its buffer need is in the table of 8.3.

- **ST-18.** `classify_with_csf`. A port of the CSF library as lasR ships it. The
  points that pass the filter and have `class` already are set to 0 first; ground
  gets `class`, but for points of class 9, which keep it, as in lasR. The points
  that the filter leaves out are not under the cloth, and keep their class; the
  filter is asked once, before any class changes (V328). The classes are those
  of lasR on one thread (OQ-255), and depend on the chunk (OQ-256). The heights
  of the cloth and the ground points are lasR's bit for bit, for any number of
  threads (EN-40).
  - The cloud is turned upside down and the cloth falls on it: it starts 0.05 under
    the lowest point and moves up to the ground. It has a particle every
    `cloth_resolution`, two beyond the box of the points on each side:
    `floor(width / resolution) + 4` by `floor(height / resolution) + 4`. So it
    depends on the points of the chunk, buffer included, as in lasR.
  - The height of the ground under a particle is that of the nearest point among
    those whose nearest particle it is, the first of equally near ones; without
    one, that of the next particle that has one in its row, to the east before the
    west, then in its column, to the south before the north, then the first that
    lasR's search from neighbour to neighbour meets.
  - In a step every particle falls and is drawn together with its 16 neighbours,
    in lasR's order: particles row by row, each with its neighbours in the order
    in which lasR enters them. A particle that meets the ground stays there. The
    steps end after `iterations`, or when the largest movement is under 0.005 and
    not 0.
  - Arithmetic is in `f64`, without fused multiply-add (V325). `cloth_resolution`,
    `class_threshold` and `time_step` are rounded to `f32` first, as in lasR: 0.65
    is 0.64999998.
  - Threads work on bands of 8 rows, each band 4 columns per row behind the one
    before. Two particles have a neighbour in common only within 4 rows and 4
    columns, so that the order of any two such particles is that of one thread.
    A cloth takes as many threads as the stage allows it (D322).
  - A cloth that has not arrived at all points when its steps end leaves ground
    unfound there. There are two causes, and for each one warning for the run,
    which names the stage, the number of chunks and what helps; with 0
    `iterations` nothing falls, and nothing is said.
    - `iterations` are used up while it falls, after some 1,430 units of height
      with the defaults. It counts as falling when a particle that does not lie
      went more than half as far in the last step as one that nothing holds. So
      a user who ends a cloth early on purpose, once it lies, is not warned,
      though it still sags beside what holds it. On steep ground a cloth that
      has not arrived can be held back as much, so that nothing is said: with
      50 `iterations` on a slope of 3 to 1 or at a cliff of 200 m. The warning
      gives the farthest that a particle went in its last step, and advises
      more `iterations`.
    - The first step is shorter than 0.005 and ends the simulation, as in lasR,
      wherever the ground is: with a `time_step` below about 0.4. More
      `iterations` change nothing; the warning advises a larger `time_step`.
  - Every chunk has a cloth of its own, over its core and its buffer (D256, D332).
    It starts at the lowest point of the chunk, so that classes differ from those
    of one chunk near the edges and anywhere else: in chunks of 100 m 1.6 % of
    1,957,907 points of a benchmark tile, and 4.5 % of the 73,403 of
    `Topography.las`. They are no farther from the classes of the files than those
    of one chunk. A larger `buffer` helps little: with 40 m, for 2.9 times the
    points, 0.9 % and 3.6 % (`docs/benchmarks.md`). The run warns when the
    automatic split cuts a chunk (EN-12, D333).
  - A noise point far below the ground holds the cloth up around it, and makes it
    start lower for the whole chunk: one 1,000 m below the square of that tile
    changes 4.3 % of the points in place of 1.6 %. A few some hundred metres too
    low can leave next to no ground, however many the steps. Such points are to
    be left out by the filter, once `classify_with_ivf` or another stage has found
    them.
  - A `class` above 31 is taken, as in lasR. A file of a format below 6 cannot
    hold it: `write_las` ends with an error that names the class and the format,
    and leaves no file (V39).
  - It asks every few milliseconds whether the run is to stop (EN-45), on every
    thread, and none stays waiting for another then.
  - The memory is known before any is taken: 29 bytes for a particle, 30 with
    `slope_smooth`, and one for each point; 120 MB for a square of 1 km at 0.5 m.
    More than 2³¹ − 1 particles, as many as lasR can count, are an error, and so
    are a coordinate that is not finite and a `cloth_resolution` that the
    coordinates cannot tell apart (OQ-285, V327).
  - Geographic coordinates are an error at plan time, and heights of two known
    units give a warning, both as in ST-19 (D343).
  - `cloth_resolution` and `time_step` must be above 0, `class_threshold` 0 or more
    (OQ-284), `rigidness` and `iterations` whole numbers from 0, and `class` one
    from 0 to 255: anything else is an error before anything is read. So is a cloud
    without `Classification`, as for `edit_attribute`.
  - The estimate of a chunk (EN-24) counts the cloth over its core and its
    buffer, at most the largest that can be made; a chunk whose points lie
    beyond the box that its source declares counts from then on with what the
    larger cloth takes beyond that, on top of all else that it holds.

## 9. Command line

```text
lasr run <pipeline.json> [options]    execute a pipeline, print the result
lasr plan <pipeline.json> [options] [--json]
                                      print the plan and its estimates (EN-17)
lasr info <source>... [--json]        print headers and a catalog (CL-4)
lasr version [--licenses]
```

Options common to `run` and `plan`:

| Option | Meaning |
|---|---|
| `--threads N` | Size of the computation pool. Default: the thread count of EN-6, which is one thread when the pipeline has no `ncores`. As there, 0 is every thread available, and no more than these are used, here with a warning (OQ-205) |
| `--memory SIZE` | Memory budget, a number with an optional suffix `K`, `M`, `G` or `T`, powers of 1024: `16G` is 16 GiB; `1M` at least, and with a warning when it is more than the memory of the machine (OQ-208), which does not look at the limit of a control group. Default: EN-22 |
| `--io-concurrency N` | Ceiling of the requests in flight (IO-6), 1 to 1,024 (OQ-208). Default: 64 |
| `--temp-dir DIR` | Directory for spill and scratch files instead of beside the outputs |
| `--allow-missing` | Skip, with a warning, the read units that a hierarchy lists and that are absent, may not be read or are damaged. Whatever leaves open whether the data is there, such as a network or a disk that fails, ends the run (IO-17) |
| `--keep-going` | Continue after a failed chunk (EN-44) |
| `--keep-partial` | Keep incomplete outputs after a failure (EN-39) |
| `--report FILE` | Write the run report (EN-49) |
| `--result FILE` | Write the result JSON to a file instead of standard output |
| `--progress`, `--no-progress` | Override the pipeline's setting |

The value of an option follows it, or is joined to it with `=`. One that starts
with `-` must be joined, so that `--report --json` is refused and writes no file
named `--json`. An option with a value is given once, and `--progress` not with
`--no-progress`. The pipeline is a local file of 64 MiB at most, or a pipe, and
not a URL. `lasr plan` checks the options that name files as `lasr run` does and
writes none of them.

`lasr run` goes in this order. The command line is read, signals are listened to
(EN-45), and the soft limit of open files is raised to the hard one, before the
first file is opened (D230). Then come the checks of plan time (EN-10), which
leave nothing on the disk, and the directories of the result and the report are
tried, so that a name that cannot be written costs no run. The run follows, then
its files are ended, the result and the report get theirs, and the progress says
100 (EN-48). The user is told how the run ended. What goes to a pipe, a device or
standard output comes last, the result before the report, whose warnings then
say when the result could not be written.

- **CL-1.** Exit status: 0 on success; 1 when the run failed or, with
  `--keep-going`, when a chunk failed; 2 when the command line or the pipeline
  is invalid, which includes every refusal at plan time (EN-10); 130, 143 or 129
  when a signal stopped the run (EN-45), which goes before the others. A file or
  a directory that takes no result, report, log or output, found before the first
  point is read, gives 1 (OQ-229). While a
  run is planned a signal ends the program at once: nothing was written. For
  `lasr run` and `lasr plan` a source that is missing or cannot be read is found
  when the catalog is built, at plan time, and gives 2. `lasr info` has no plan:
  it gives 1 when a source is missing or cannot be read or the inputs make no
  catalog, and 2 only for what is wrong in the command line itself, before any
  source is looked at (D101). A result that cannot be written whole to standard
  output gives 1. A standard output that was closed before the program started
  is the null device, on which Rust opens it, and what is written there is
  written.
- **CL-2.** Standard output carries what the command was asked for and nothing
  else: the result JSON of `lasr run`, the plan of `lasr plan`, the JSON or the
  text of `lasr info`, the text of `lasr version`, with `--licenses` too, and of
  `lasr help` (D102).
  Progress, warnings, errors and the text of `info` stages go to standard error.
  Characters that act on a terminal, the controls and those that change the
  direction of text, are printed as escapes when they come from a file or a
  name; in JSON as `\u009b`, which a parser reads as the character. A value that
  an option cannot take, such as a number that is none, is not repeated; the
  name of a file that cannot be written is, without what IO-4 hides. Another
  argument that is refused is repeated only when it can be the name of a command
  or an option, up to 20 letters and dashes: another may be a signed URL (IO-4).
- **CL-3.** `lasr version` prints the version of the program and the lasR
  commit whose JSON and behaviour it follows, with its tag, and whether
  network access is compiled in (AR-4). With `--licenses` it prints instead the
  license of the program, the crates that this binary holds, for its platform and
  its features, with their licenses and the texts of these, that of the bundled
  root certificates included (D13), and the list of the code that was translated
  (`THIRD_PARTY.md`).
- **CL-4.** `lasr info` builds the catalog of its sources (IO-43 to IO-47)
  and reads no point; the files of a VPC are opened for what the VPC does
  not supply. With `--json` it writes one JSON object to standard output:
  - `sources`: one object per source, in catalog order, with `location`
    (without its query string, IO-4); `kind` (`las`, `laz`, `copc` or
    `ept`); `version` (`"1.4"`; absent for EPT); `point_format`;
    `point_count` (null for an EPT dataset that does not give it, D95);
    `bounds` (`[xmin, ymin, zmin, xmax, ymax, zmax]`, as
    declared); `scale` and `offset` (three numbers each); `crs`, with
    `wkt` (empty when none is known), `horizontal_epsg` and `vertical_epsg`
    (DM-36, DM-40; null when absent) and `linear_unit` (the name, as the
    CRS writes it, and the factor to metres of the linear unit of the
    horizontal part, as the members `name` and `factor`, null when unknown);
    `index` (`none`, `lax`, `copc` or `ept`); and `records`, one object per
    variable-length or extended record with its `user_id`, `record_id`,
    `description` and `length` (for EPT, those of the probe tile, IO-38);
  - `catalog`: `sources`, the number of sources; `point_count`, their sum
    (null when one is); `bounds`, the union of their bounds; and `crs`, the
    CRS that DM-39 selects, in the form above.

  Every file is opened once, so that what is told of a source is told of one
  file, though another may take its place meanwhile.

  A source that cannot be read, or that is not there, does not hide the others
  (D104, D164): a file of a directory or of a VPC, a file that the command line
  names itself, and an EPT dataset that cannot be opened, whatever of it is at
  fault: its `ept.json`, a page, a tile, or a limit of its hierarchy (D147,
  D157). Nor does a directory that the command line names
  and that is not there or cannot be listed (D167). A local input that is not
  there, or cannot be looked at, is taken for one when its name does not say
  that it is a `.las`, `.laz`, `.lax` or `.vpc` file or an `ept.json`: `tilse`,
  and `gone.md` too. `unreadable` then names the directory as it was given, once,
  since its files are not known; one whose listing fails half way is named so and
  none of its files is printed, for those listed until then would pass for all
  of it. A directory that is there and holds no LAS or LAZ file is no fault, and
  nothing is said of it unless there is nothing else (IO-43). The sources that
  can be read are printed, each other one is named on standard error with its
  error, and the exit status is 1. The JSON object has a third member,
  `unreadable`, always there and empty when every source was read: one object
  per source that could not be, in catalog order, with `location` and `error`,
  the message; both show the name as the message on standard error does, by the
  rule of IO-4. A message that does not hold the location of the source, such as
  that of a tile or of S3 access, stands after it on standard error. `catalog`
  counts, adds up and joins the sources of `sources`
  alone, so that its totals are short whenever `unreadable` is not empty; for a
  VPC this drops the count and the box that the VPC declares for the tile too.
  When no source is left, because each is unreadable or, beside an unreadable
  one, holds zero points, `sources` is empty, `sources` and `point_count` of
  `catalog` are 0, its `bounds` `null` and its `crs` that of a source without
  CRS; inputs that are all read and hold no point stay an error (IO-43).

  What is wrong with S3 access or the network does not end the command either,
  though it ends a run (D145, D149): a source whose credentials or bucket S3
  refuses is named and the others are reported (D150), and so are those that
  cannot be read because the access, a proxy or a certificate bundle is not set
  up as it must be, or because a server does not answer. Each source is asked
  for and named, whatever the others met, and a refusal costs one request for
  each; but once a server that gave no file has failed for 3 files in a row, by
  no answer, one that it did not finish, or one that says that it is overloaded
  or failing, its other files are named with a message that says that they were
  not asked for, and why (D168, D170, D186, D187, IO-45).

  No other failure that ends a run ends the command, for what it leaves open is
  whether one source can be read, and that source is named: an answer that tells
  nothing of the file, such as a 403 for a signed link (D149, D154, D158); one
  that is no LAS or LAZ file at all, such as a sign-in page (D172); a
  dataset whose hierarchy is too large or in which no tile is found in time
  (D157, D159); and a local error that may pass (D162), no file descriptor left,
  a disk that fails, a file that changed while it was read. The next source is
  read as if nothing had been, so that an error of the machine that lasts names
  every local source, each with its cause; the exit status 1 says that the result
  is not whole, and the command may be run again. Nor does a header that makes
  a reader of lasr-rs panic, a defect that says nothing of the file: the source
  is named with an internal error (D173, EN-43).

  A point count that no file can hold, which the header of a LAZ file may give
  (below) and a VPC too, hides no source either. When the counts add up to 2^64
  or more, `point_count` of `catalog` is null, the text says that it is not
  known, and a warning names the source with which the sum passed it; a run
  refuses such a catalog.

  What concerns no single source still ends the command with nothing printed:
  - inputs that do not mix, or one that is there and of an unknown kind
    (`README.md`);
  - a URL whose path does not end as that of a source does, such as that of a
    directory, which cannot be listed (IO-43). A URL typed without its scheme is
    a local name, and is named as a source that is not there;
  - a `.vpc` file that is not there or cannot be read or parsed;
  - inputs without any LAS or LAZ file, such as an empty directory alone or a
    VPC without features, or whose files were all read and hold no point;
  - one file reached twice (IO-43). A URL is compared before it is asked for, so
    that the same one given twice ends the command whether it is there or not. A
    local file that is not there is no file yet: it is named as often as it is
    given;
  - an error that says that the run has ended, by a panic of the scheduler
    (D130).

  A source that the catalog leaves out (IO-44) is not in either. The count, the
  bounds and the CRS of a source of a VPC are those the VPC declares, the rest
  comes from its file (IO-47). An edge of Z that is not a finite number, which
  IO-44 does not refuse, is `null`. Bytes of a record or a WKT that are not
  UTF-8 become U+FFFD, and so do those of a path in `location`, which then does
  not name the file: a script that needs it reads the names itself. The
  `length` of a record that is cut at the point data (IO-24) is what is read of
  it, not what its header gives. The chunk table of a LAZ file is not read, but
  when its counts disagree (IO-24), so what is wrong in it is not told. Nor is
  a count that is more than the file holds: that of a LAS file is refused when
  it is opened (IO-24), that of a LAZ file when its units are listed, as a read
  of its points does (IO-29). That a file seems to be cut short is, on standard
  error as every warning, with and without `--json`, where opening the file
  shows it (IO-24, D178); a file that is refused, as one whose extended records
  are cut is (D103), has its error alone.

  Without `--json` the same is printed as text for a person to read: each source
  after its name, then `catalog` with the number of sources, that of the
  unreadable ones when there are any, and the totals. A point count that is null
  in the JSON is `not known`, and bounds, a code, a unit or a WKT that are not
  there are `none`. A script takes the JSON: the layout of the text is not
  specified and may change.

## 10. Quality requirements

### 10.1 Performance targets

Phase 0 measured the baselines given beside each target (`docs/benchmarks.md`;
the local ones on a quiet machine on 2026-12-12, the remote ones on
2026-12-11); P1-0 measured lasR's part of QR-1 again at the reference,
v0.23, on a quiet machine on 2026-12-21. At the end of phase 0 the targets
were reviewed and kept: none of those that phase 0 measured (QR-1, QR-2,
QR-4, QR-5) is out of reach; QR-3, QR-6 and QR-7 were not measured, and
QR-1 still holds for the decoder at v0.23. Those that the decoder alone meets
with a margin must still hold for the whole engine. All comparisons are with
lasR on the same machine, same data, same threads. QR-1 and QR-2 are decided at
1, 4, 8 and 16 threads (D182). The data are pinned in the plan.

Phase 0 measured lasR at `d106d8a4`, the reference of phase 0. lasR v0.23
changed its read loops: the progress is updated, and an interrupt checked,
every 1,024 points instead of every point, and a streamed pipeline has its
own progress bar (lasR issues 371, 168 and 379). P1-0 measured lasR's series
of P0-4 at v0.23 and at `d106d8a4` in one session (`docs/benchmarks.md`,
section P1-0): v0.23's `read` is 3 % faster on one thread and 21 % faster
at 16 threads, its `stream` 9 % faster at 16, and `summarise()` did not
change. QR-1 gives the baseline at v0.23, with that of phase 0. The other
lasR figures of this section are remote (QR-5) and were not measured again:
v0.23 did not change how lasR reads EPT tiles.

- **QR-1.** Decoding: reading and counting the points of the 45-million-point
  benchmark tile is at least as fast as lasR running `nothing(read = TRUE)`
  on it. Baseline at the reference, lasR v0.23 (P1-0): the phase 0 decoder
  loads the tile into columns 1.45 times as fast as lasR on one thread
  (paired rounds, 1.448 to 1.468), 1.44, 1.61 and 1.69 times at 4, 8 and 16
  threads (42.23 against 25.05 million points per second at 16). At "16
  threads" lasR capped itself at the 14 logical CPUs available (it warns)
  while `laz` ran 16 workers on them; with 14 workers, one per CPU, `laz` is
  1.72 times as fast. With threads these ratios divide the `laz` rates of
  2026-12-12 by lasR's of 2026-12-21; lasR at `d106d8a4`, measured on both
  days, agrees within 3 %. Phase 0 measured, with lasR at `d106d8a4`, 1.51,
  1.53, 1.73 and 2.09 times, and 2.14 with 14 workers (43.18 against 20.17
  million points per second). `laz` alone decodes at 1.06 times the speed
  of LASzip. Met by the readers of phase 1 (P1-11, 2026-12-23), on another
  machine: 1.27, 1.30, 1.44 and 1.82 times as fast as lasR v0.23 at 1, 4, 8
  and 16 threads. On that machine they take 5 to 8 % longer than the phase 0
  decoder.
- **QR-2.** Pruning: on the same tile, decoding only what a `max` raster with
  the filter `Classification == 2` needs is at least 1.5 times faster than
  decoding every attribute. Baseline: decoding Z and classification only is
  1.55 to 1.71 times faster (medians at 1 to 16 threads; single rounds down
  to 1.36 at 14 threads). Met by the readers of phase 1 (P1-11): 1.67 to 1.71
  times at 1 to 16 threads, no round below 1.67.
- **QR-3.** Rasters: a 1 m `max` raster over the four benchmark tiles takes no
  more wall time and no more peak memory than lasR's best strategy.
  Baseline: not measured in phase 0; P2b-4b records it.
- **QR-4.** Remote: for a bounded query on a remote EPT dataset, every tile is
  fetched once per run, whatever the number of chunks, while the bytes kept
  stay below the limit of IO-12; beyond the limit, the tiles fetched again
  are counted and reported (IO-13, EN-49), never silently. The bytes fetched
  as point data are then at most 1.05 times the size of the tiles that
  touch the query grown by the buffer. Retries and metadata are reported
  apart. P2a-4 checks it on a recording of the remote benchmark query at the
  default limit, and checks forced eviction separately. Measured on the reads
  alone, without the engine, on 2026-12-24: 4, 16 and 64 chunks with buffers of
  20 m ask for each of the 1,592 tiles once, 1.00 times their bytes; with a
  limit of 16 MiB, read one after the other, they ask again for 22, 22 and 282
  tiles, 2, 2 and 17 % more bytes. Through the engine it is the same at the
  default limit, loaded and streaming, and each tile is decoded once; with 16 MiB
  one chunk after the other asks again for 20 to 22, 20 to 21 and 270 tiles, all
  counted (P2a-4h). Baseline, computed from the hierarchy and the
  tile sizes: without a shared cache they would fetch 7, 15 and 62 % more bytes
  than the tiles, 7, 15 and 46 % without buffers, so the target rests on IO-12;
  lasR's
  `parallel-ept-acquisition` branch fetched 566 MB for 391 MB of tiles
  (measured).
- **QR-5.** Remote stability: the benchmark query of the plan completes five
  times out of five at default settings with 16 threads; retries stay below
  1 % of the requests; no attempt lasts longer than the bounds of IO-8 allow
  (the time a request spends queued, the time waiting of IO-13, is long by
  design when many reads are handed over at once); the wall time is no more
  than lasR's best recorded time on the same host.
  Baseline on the development host: lasR's best is 154.7 s (branch
  `parallel-ept-acquisition`, `concurrent_files(16)`; 3,662 s at `d106d8a4`,
  the reference of phase 0); the phase 0 fetcher, decoding on 16 threads at
  a fixed 16 connections, took 33.3 s (median of three rounds, 33.2 to
  35.0 s; the check run took 39.4 s), with no retry in the four runs.
- **QR-6.** Scaling: a streaming pipeline on local files reaches, at 16
  threads, at least 70 % of the speed-up that a purely computational loop
  reaches on the same 16 threads of the same machine. Baseline: not measured
  as such in phase 0; `laz` decoding by chunk ran 9.0 times faster on 16
  threads than on 1 (on 7 performance cores with two threads each).
- **QR-7.** Memory: on the four benchmark tiles with a budget of 4 GiB, the
  measured peak stays below the budget plus 15 %. Baseline: not measured in
  phase 0; points held as columns of scaled `i32` take 32 bytes each with
  every attribute of point format 6, against 44 with `f64` coordinates. glibc
  is not told to give freed blocks back for this (D326).

### 10.2 Robustness and portability

- **QR-8.** Parsers of external data (LAS headers and records, chunk tables,
  LAX, COPC hierarchy, EPT JSON, VPC, TIFF, pipeline JSON, filter and metric
  strings, the shared files and the credential JSON of AWS, the errors of S3)
  are fuzzed. A crash or a hang found by fuzzing is a bug of the highest
  priority, and so is an allocation out of proportion to the input. A parser
  gets its fuzz target in `fuzz/` with the work package that adds it: the LAS
  reader has `las_open` and `las_read`, the LAZ reader `laz_read`, the COPC
  reader `copc_read`, the EPT reader `ept_info` and `ept_hierarchy`, the parser
  of virtual point clouds `vpc_parse`, S3 access `s3_shared_file`,
  `s3_credentials` and `s3_refusal`, the WKT parser and the rule for GeoTIFF
  keys (DM-36) `crs`, the `.lax` index `lax`, filters and metrics `filter_parse`
  and `metric_parse`, pipeline JSON `pipeline_read`, and the reader of rasters
  `geotiff_read`. The nightly job runs
  them with libFuzzer; the body of a target is a function that uses only the
  public interface of its crate and that the tests of that crate also run on
  stable, over mutations of the fixtures. The targets check the memory of each
  call of the product (D45): the sum of the sizes of the blocks allocated by
  Rust code and not yet freed, at its highest during the call, less what it was
  when the call started, a block that is resized counting twice while it is. The
  input itself, held before the call, is not in it. For an input of `n` bytes a
  call of the LAS reader may hold 64 KiB plus

  - 16 `n` to open a file, list its extended records, give the header fields
    for a writer or the warnings, prepare a selection, or print any of these
    or an error;
  - 12 `n` to read points;
  - 8 `n`, and 64 more for each of the first 100,000 bytes, to read the CRS,
    whose WKT is not parsed beyond that length (D75).

  A call of the CRS module on a WKT alone may hold 4 `n`, and 68 more for
  each of the first 100,000 bytes; on GeoTIFF keys or codes, 4 `n`; each with
  the same 64 KiB.

  A call on a `.lax` index (IO-48) may hold 64 KiB plus

  - 20 `n` to parse it, check it against a file or print why it is refused;
  - 16 `n` to give the records of a region.

  A call of the parser of virtual point clouds, which reads a whole file at
  once, may hold 64 KiB plus

  - 10 `n` to resolve the locations of its files, give its warnings, or print
    them or a fault;
  - 10 `n` plus 100 bytes for each byte of the longest string of the input, up
    to the longest WKT that is parsed (D75), to parse it: a WKT costs what
    one of a LAS file does, but a tree of all the values of the text, 16 to 50
    times it, is a finding.

  Opening a LAZ file may hold 128 KiB plus 16 `n`: it includes reading the
  chunk table and listing the units when the two point counts disagree
  (IO-24), and the models of the table alone take 65 KB.

  The input says little of what a LAZ file decodes to: a valid one holds hundreds
  of points a byte (D43). A caller bounds what it asks for, by batches (EN-27),
  and so does the target: at most 1,000 points a read, and 10 that start at
  most 70,000 deep in their unit, past 65,536, the points that a block sized
  from a count alone once held. What a read may hold is bounded by what it asks
  for, by the input, and by the models of the decoder, which D48 caps. Listing
  the units of a LAZ file may hold 128 KiB plus 16 `n`; reading or decoding `p`
  points of a file of records of `r` bytes, `e` of them extra, 6 MiB plus

  - 12 `n`, as for an uncompressed file;
  - `p` × (2 `r` + 160): the records, and the columns made of them with the
    attributes that read as 0 (D39);
  - 2,600 for each of the first 4,096 extra bytes, four times that for
    formats 6 to 10, once for each scanner channel.

  Loading the hierarchy of a COPC file and listing the nodes of a query may
  hold 16 KiB plus 10 `n`; opening the file and decoding a node may hold what
  they may of a LAZ file.

  A call that reads a shared file of AWS or the JSON of a credential endpoint
  may hold 64 KiB plus 160 `n`, and one that prints what was read, or an error,
  16 KiB whatever the input. Reading why S3 refuses a request may hold 1 KiB,
  whatever the input: only the name of a region is kept.

  Reading an `ept.json` of `n` bytes, or printing it, may hold 16 KiB plus
  4 `n`, and making its CRS 64 KiB plus 100 `n`; taking a hierarchy page of
  `n` bytes, with what the walk keeps of it, 4 KiB plus 8 `n`; listing the
  nodes, 16 KiB plus 4 `n`. A tree of the values of the JSON is a finding, of
  either file.

  Parsing the texts of a filter or the names of metrics may hold 16 KiB plus
  64 `n`, and so may evaluating what was parsed on the 130 points of the
  target.

  A call that reads the document of a pipeline may hold 64 KiB plus 32 `n`,
  and one that prints what was read 16 KiB plus 4 `n`, an error 16 KiB
  whatever the input: a tree of all the values of the text, 48 times a list
  of one-digit numbers while it grows, is a finding.

  Opening a GeoTIFF file may hold 128 KiB plus 8 `n`, and taking the CRS from
  the text of the file beside it what a WKT may, and `n` more. Reading a window
  of it may hold what the reader says of itself and of its store, and 64 KiB:
  the bytes of a strip or tile packed and unpacked, a row, and the tables of the
  decoder. The target reads windows of 48 by 48 cells, and only where a strip or
  tile unpacks within 16 MiB in all.

  An input is at most 256 KiB long, four times what the reader asks for at once,
  and 512 KiB for the LAZ reader: a chunk table longer than the 64 KiB it asks
  for at once belongs to a file of more than 400 KB. A target of another parser
  sets the bounds of its calls in the same way, from the inputs that cost the
  most.
- **QR-9.** Supported platforms: Linux x86-64 and arm64, macOS arm64, Windows
  x86-64. Continuous integration builds and tests the first, third and fourth
  from phase 0, and checks that the second compiles without the `remote`
  feature. The build of the second with `remote`, whose TLS crypto provider
  is native code, is checked at each release: the workflow of the releases
  builds the binaries of the four platforms with `remote`, each on a machine of
  its own kind, starts them and packs them. Those for Linux need glibc 2.35 or
  later (OQ-330), and that for macOS, macOS 11.
- **QR-10.** The product builds with stable Rust, pinned in
  `rust-toolchain.toml` to the release current when phase 0 starts (1.100).
  A nightly toolchain is used only by the fuzzing and Miri jobs.

### 10.3 Dependencies

- **QR-11.** No system library is required to build or run, but for those that
  every system of the platform has: a release for Windows holds the C runtime.
- **QR-12.** The allowed direct dependencies are listed here. Adding one needs
  a line in section 1.3 with the reason. Dependencies used only for tests,
  benchmarks and fuzzing are not bound by this list, but QR-14 applies to
  them.

| Crate | Used for | In crate |
|---|---|---|
| `laz` | LAZ codec | `lasr-io` |
| `rayon` | Thread pool | `lasr-algo`, `lasr-engine`, `lasr-io` |
| `serde_json` | Pipelines, EPT, VPC, reports, the answers of the credential endpoints (IO-19) | `lasr-io`, `lasr-engine` |
| `ureq` 3.6, pinned to that minor version (`~3.6`), with its `rustls` feature | HTTPS, feature `remote`. The crypto provider is the one that feature bundles. Pinned because IO-13 counts connections through its `unversioned` transport API, which its semver promise does not cover; moving to another minor version is a recorded decision | `lasr-io` |
| `webpki-root-certs` | The public root certificates that IO-16 trusts, to which it adds those of `SSL_CERT_FILE` and `AWS_CA_BUNDLE` (D20); CDLA-Permissive-2.0 (D13); feature `remote` | `lasr-io` |
| `crs-definitions`, pinned to `=0.6.0`, with its default features off and its feature `wkt` | The EPSG table of DM-40 (D19); CC0-1.0. The default feature `proj4` would add 0.88 MB to a binary for PROJ strings that nothing uses | `lasr-core` |
| `miniz_oxide` | Deflate for GeoTIFF, written (IO-55) and read (IO-59) | `lasr-io` |
| `ruzstd` | Decoding ZSTD strips and tiles of GeoTIFF inputs (IO-59, D295), without its default features but `std`; MIT | `lasr-io` |
| `weezl` | Decoding LZW strips and tiles of GeoTIFF inputs (IO-59, D295); MIT or Apache-2.0 | `lasr-io` |
| `robust` | Exact geometric predicates (phase 3), which check the project's own | `lasr-algo`, in tests |
| `lexopt` | Command-line parsing | `lasr-cli` |
| `libc` on Unix, `windows-sys` on Windows | Bindings for the `platform` module (AR-5); they add no native code | `lasr-engine` |

- **QR-13.** The `delaunator` crate is not used as it is: its in-circle test is
  a plain floating-point determinant, the defect lasR fixed in its own copy
  (lasR pull request 316) because near-cocircular ground points made the
  triangulation loop for ever (V303). The triangulation is a port of lasR's
  patched code (OQ-8, AL-1), and that to which points are added one by one of
  lasR's incremental code (AL-6). Their tests are exact, on the whole numbers
  that the file stores for the coordinates; `robust` checks them in the tests.
  lasR first subtracts the centre of the chunk in `f64`, so that what is rounded
  away differs from chunk to chunk, and with it the triangles of points that lie
  almost on one circle. It adds no noise. Four points on one circle are decided
  as if the smallest of them, by x and then y, lay a little inside: a rule that
  needs nothing but the coordinates, so that a set of points has one
  triangulation, whatever their order, and a part of the set the same one where
  the points around are there. It ends: an exact test flips an edge only when
  that lowers the surface over the points lifted to x² + y², by an infinitesimal
  for a tie, so no triangulation comes twice. The rule holds together because it
  is one perturbation of all points, larger for the smaller ones, and three
  points of a circle are never on one line.
- **QR-14.** A check in continuous integration (`cargo deny`) verifies every
  dependency, direct or not, against a list of licenses that this project
  maintains and that holds only licenses compatible with GPL-3, reports open
  security advisories, and reports duplicated versions. Another check fails when
  the licenses that the program prints (CL-3) are not those of its dependencies,
  or when one of these comes without a license text.
- **QR-15.** `unsafe` is forbidden in every crate except in two modules: one
  in `lasr-core` for reinterpreting byte buffers as typed columns, and the
  `platform` module (AR-5). Every `unsafe` block there has a comment that
  states why it is sound; the first module is covered by tests run under
  Miri.

## 11. Verification

- **VF-1.** Tests are in two tiers. The first needs no external tool and runs
  on the three platforms in continuous integration: unit tests, property
  tests, and comparisons with golden files. The second is an interoperability
  job on one Linux image that holds lasR at the reference commit, PDAL and
  GDAL; it produces the golden files and runs the checks that need those
  tools.
- **VF-2.** Conformance with lasR. The same JSON pipeline is run through lasR
  and through this engine and the outputs are compared:
  - point clouds: the same multiset of points with all attributes; the same
    order when lasR's order is defined (one file, one thread);
  - rasters: the same grid, no-data in the same cells, values equal for
    `max`, `min` and `count`, and within a relative difference of 1e-5
    otherwise;
  - vectors: the same features after sorting, coordinates within tolerance;
  - result JSON: the same structure, numbers within tolerance.

  The result JSON of lasR is obtained from a driver that returns
  `Engine::to_json`, not from R, which returns other structures.
- **VF-3.** A conformance case that touches a deviation of section 12 names
  it and states the points or cells it may affect; the rest must agree.
- **VF-4.** Invariants, tested on every source kind (LAS, LAZ, LAZ with LAX,
  COPC, EPT) and every chunking mode:
  - partition: by file, by grid and after an automatic split, the core points
    of all chunks are the points of the catalog, each exactly once, including
    with tiles that share an edge; a query owns exactly the points of its
    shape. Also with sources of other scales: `edges/scales/fine.las`, in steps
    of 0.01, and `coarse.las`, in steps of 0.25, in chunks of 10 m, where
    points of the first round over the edge between a fine chunk and a coarse
    one, once from each side (D136, `summarise_scales_chunks`). Every point has
    exactly one owner in by-grid chunks, in the cells of an automatic split and
    in rectangles that touch, but that a point on the edge two rectangles share
    is of both (DM-22). `fine_y.las` and `coarse_y.las` are the same along Y.
    The points of DM-24 outside their file's box can have none, by grid: in a
    square that was left out, and in one whose chunk does not read their file
    (`edges/strays`);
  - equivalence: one dataset stored as LAS, LAZ, COPC and EPT with the same
    scale and a point format of 6 or more gives the same multiset of points;
  - chunking: a raster computed in several chunks equals the raster computed
    in one chunk, at a resolution that does not divide the tile edges, with a
    window, at edges within a cell and on a cell line
    (`rasterize_window_chunks`, D138), and with sources of other scales
    (`rasterize_scales_chunks`), where Z may differ by its rounding; by file,
    by grid and after an automatic split, not for queries, and but for the
    exceptions that DM-32 names. The tiles include an empty corner
    (`rasterize_l_shape`), gaps, and negative coordinates;
  - determinism: 1, 2 and 8 threads give the same output bytes;
  - round trip: read then write then read gives the same points, and the
    same records except those IO-23 rebuilds or drops.
- **VF-5.** Second opinions: PDAL for point counts and bounds; GDAL for the
  rasters this engine writes; `copcverify` for COPC files.
- **VF-6.** Remote code is tested against a local HTTP server that can delay,
  throttle, drop and truncate answers and that can replay recorded traffic.
  Tests against public data are optional and report requests and bytes, not
  wall time.
- **VF-7.** Fixtures cover what the requirements claim: every LAS version and
  point format, the defects of IO-24, a CRS in an extended record, extra
  bytes with and without scale, tiles that share an edge, points on cell
  lines, and an EPT dataset with a root tile and at least one hierarchy file
  reached through −1.

## 12. Intentional deviations from lasR

| ID | lasR | lasr-rs | Why |
|---|---|---|---|
| V1 | By-grid chunks are closed boxes; a point on a shared edge is in two chunks | Half-open cells (DM-21) | Each point is processed once |
| V2 | `write_las` keeps buffer points when the chunk buffer is 0; the EPT reader does not clip to the query | Points outside core and buffer are dropped, buffer points are flagged by the engine and never written unless asked (DM-23, IO-53) | Fixes the bounded-query bug found in October 2026 |
| V3 | An EPT source enters the catalog with 0 points and the bounds of the whole dataset | The planner estimates points per chunk from the hierarchy (EN-13) | Needed for memory admission and COPC depth |
| V4 | `.lax` files are written beside LAS/LAZ inputs when some lack an index and a buffer or several queries need one | Never, unless `write_lax` is in the pipeline (IO-51) | Inputs may be remote or read-only |
| V5 | GeoTIFF with ZSTD level 9 | Deflate (IO-55); ZSTD is read | No native code |
| V6 | Four parallel strategies | One thread count (EN-6) | One scheduler |
| V7 | A missing attribute reads as 0 silently | Same value, with a warning (DM-6) | Typos become visible |
| V8 | A chunk overwrites the cells it shares with its neighbours, no-data included; with buffer 0 those cells miss points and depend on the order of writing | Shared cells are reduced or agree (DM-32) | A chunked run equals an unchunked one, but for what DM-32 names |
| V9 | The LAS reader accepts every LAStools flag; the EPT reader ignores all but `-depth`; other stages ignore flags | A documented subset, for every source; other uses are errors (7.2) | LASlib is not used |
| V10 | The raster and vector formats of a fixed list of GDAL drivers | GeoTIFF, VRT, GeoJSON, FlatGeobuf | GDAL is not used |
| V11 | CRS handled by GDAL and PROJ | Metadata only (4.7); no `write_vpc` | Decision D4 |
| V12 | An EPT dataset or a COPC file is one chunk unless `chunk` is set (`v0.23`) | Split along the octree above a point target (EN-12) | A whole dataset rarely fits in memory |
| V13 | In by-file chunks a neighbour's point inside the closed box of the file is a core point of both chunks: points on shared tile edges are duplicated (`summarise_edges_tiles`: 242 points for 225). Every file whose box meets the chunk's box is read, even with a buffer of 0, so files that overlap are counted once per overlap (`summarise_overlapping_files`: 11,665 points for 1,100) | A point is a core point of its own file only (DM-20); with a buffer of 0 no other file is read (DM-25) | Each point is processed once |
| V14 | A tile or hierarchy page that cannot be read is skipped with a warning | An error, unless the user allows missing units (IO-17) | No silent holes |
| V15 | `PointSourceID` is held as `i16` and clamped at 32767; `ScanAngle` of formats 6 to 10 is held as `f32`, so that its metrics differ in the last bits (`summarise_metrics_synthetic`), and a condition can differ for points at its bound | `u16`; scaled `i16` (DM-2) | The file's values are kept |
| V16 | Until v0.23, a circle that crossed the catalog box was replaced by the circle centred on the clipped box with half the width (x) of that box as radius, cut by the box (`reader_circles`: 2,484 points for the 2,308 of the disc; `write_las_circle_edge`: 113 for 231), and a raster masked the cut circle with that smaller circle (`rasterize_circle_edge`: 84 cells). Since v0.23 (lasR issue 147) the circle keeps its centre and radius, or becomes its clipped box when its disc holds that box | No longer a deviation: the points of the disc (DM-22), with the area, the window and the grid of lasR v0.23 (DM-19, DM-27, DM-31, ST-3, D23) | Kept for its number; lasR fixed it in v0.23 |
| V17 | `edit_attribute` truncates `value` to an integer; removing one flag removes all flags of its byte | The real value; that flag only (ST-4, ST-6) | Defects |
| V18 | `stop_if` stops a chunk only in loaded mode. When the pipeline streams, the stages before `stop_if` run on a stopped chunk and those after it are not set up for it: before the reader, `stop_if` crashes the run when the first chunk of a pipeline copy is stopped (`stop_if_streaming`); when it is not, the run completes and the later stopped chunks read nothing (`stop_if_streaming_first_kept`); after it, the stopped chunks are read and streamed into stages that keep the box of the last chunk not stopped, or the coverage box before any (`stop_if_streaming_after_reader`: 1,355,607 points for the 823,945 of the chunk kept), and a per-chunk `rasterize` crashes (`stop_if_streaming_rasterize`) | Honoured in both modes (EN-47) | Same result in both modes, no crash |
| V19 | Files of a directory in the order of the operating system | In byte order of their names (IO-43) | Reproducible chunk indexes |
| V20 | LAS 1.5 is accepted by LASlib, without a warning: the LAS and LAZ files of LAStools give their 3002 points (`summarise_las15`) | Refused (IO-22) | A decision on the scope of version 1 (D14) |
| V21 | In a merged raster, a point on the edge of a chunk's raster window is moved into the last row or column of that window (`rasterize_bcts_max_1m`: 16 cells); when the window has buffer cells, a point on the south edge of the core region falls into a buffer row and is lost (`rasterize_cell_lines_7m`: 4 cells). For files written per chunk the specification follows lasR (DM-29) | One grid for the whole raster (DM-29) | A chunked run equals an unchunked one |
| V22 | Only GeoTIFF key 3072 is read from LAS files: a CRS in key 2048 alone is lost (`crs_geotiff_geographic`), and the vertical key 4096 is dropped from summaries and rasters (`crs_geotiff_projected_vertical`, the rasters of the `bcts` tiles) | Keys 3072, 2048 and 4096 (DM-36): the summary's `epsg` by the rows of DM-36 (ST-3); rasters carry the keys of the source (IO-56) | Geographic and compound CRS |
| V23 | `info` prints to standard output | Standard error (CL-2) | Standard output carries the result |
| V24 | Output files are created when the pipeline is parsed and partial files stay after a failure | Temporary names and commit (6.7) | No half-written outputs |
| V25 | A written LAS file gets a WKT record whenever lasR has a WKT: the source's, or the WKT 2 that GDAL makes from an EPSG code (GeoTIFF keys, `set_crs` by code, EPT `srs`). No record for user-defined keys or no CRS (`crs_*`, `write_las_extra_bytes`). With the record, bit 4 of the global encoding is set and the number of records and the offset to the point data change (`write_las_merged_laz` and the other cases tagged V25). The record ends with one NUL, which lasR adds when the source's has none | One CRS per file, in one form (IO-26): in formats 0 to 5, a CRS that came from GeoTIFF key records keeps those records and gets no WKT record. The WKT record ends with one NUL, as lasR's | One CRS in one form: LAS 1.4 lets formats 0 to 5 use "either GeoTIFF or WKT, but not both" |
| V26 | The `mode` metric keeps the value of the first point when it is among the most frequent, else the first of them in the order of a hash table (`rasterize_all_metrics`: 642 cells of `z_mode`) | The smallest of the most frequent values (FX-11) | Reproducible |
| V27 | When the legacy and the 64-bit point counts of a LAS 1.4 header disagree, the legacy count is used unless it is 0 | The count that matches the file, else the 64-bit one (IO-24) | Fewer points are lost |
| V28 | Points outside the header box of a LAS file are dropped when it is read (`defect_header_bounds_stale`: 64 of 100). Points of an EPT tile outside `boundsConforming` are read as buffer points: `summarise` does not count them, `write_las` at buffer 0 writes them (`summarise_ept`: 73,396; `write_las_ept_whole`: 73,403). With a VPC, a point beyond its file's declared box but inside a neighbour's is counted by the neighbour's chunk (V13, `summarise_edges_vpc`, where every point lies in some declared box); a point outside every declared box is not tested | Kept, owned as DM-20 and DM-21 say, and counted in the report (DM-24) | A stale header loses no point |
| V29 | Return numbers and numbers of returns of formats 6 to 10 are read through LASlib's legacy 3-bit fields: values above 7 become 6 or 7 (`summarise_formats`, `formats_write_las`, `add_rgb_existing`) | The values of the file, 0 to 15 (DM-2) | The file's values are kept |
| V30 | When the CRS is known only by EPSG codes (GeoTIFF keys, `set_crs` by code, EPT `srs`), the `crs.wkt` of `summarise` and the WKT record of a written file hold the WKT 2 that GDAL makes from the code (`summarise_bcts`, `set_crs_epsg`, `write_las_ept_whole`) | The WKT of the EPSG table (WKT 1 for most codes) when the CRS is one code of the table (DM-40); no WKT, so `wkt` is empty (ST-3), for a code outside the table or a horizontal and a vertical code. In formats 0 to 5 a code is written as GeoTIFF keys (IO-26) | No CRS database beyond the EPSG table (D4, D19) |
| V31 | A LAS file of format 6 or more is written from a CRS known only through GeoTIFF keys: the keys are copied and GDAL's WKT is added (`write_las_version_pdrf`) | The WKT that the EPSG table gives for the code of the keys, alone (IO-26, DM-40); the run fails before reading and asks for `set_crs` with WKT when no WKT is known: user-defined keys, a vertical key, a code outside the table (DM-38) | LAS 1.4 forbids GeoTIFF keys in these formats; no CRS database beyond the table (D4, D19) |
| V32 | The CRS of an EPT source is `srs.wkt`, else the WKT GDAL makes from the EPSG code of `srs`, else the probe tile's (`summarise_ept`) | No longer a deviation: the same order, with the WKT of the EPSG table for the code of `srs` (DM-35, DM-40); the text of that WKT differs from GDAL's as V30 says | Kept for its number; draft 3 took the probe tile's CRS before the code, having no table |
| V33 | Under a depth limit, a node whose count is −1 in its parent's hierarchy page has its own page loaded only when the node lies above the limit: such a node at the limit is not read (`reader_ept_depth`: 102 points for 155) | Every node at or above the limit is read (IO-35, IO-39) | No silent holes |
| V34 | When chunks have no point, every per-chunk raster is created, but the result lists the names of the first k chunks (k the number of chunks with points) followed by empty strings, and a VRT lists the tiles of the first k chunks (`rasterize_per_chunk_empty`, `rasterize_vrt_empty`) | The file of every chunk, in chunk order (EN-9, EN-46, IO-58) | The result names the files written |
| V35 | `write_las` per chunk creates and lists a file of 0 points for a chunk that reads only buffer points (`write_las_buffer_only_chunk`) | No file for a chunk without core points (ST-9) | No empty files |
| V36 | Until v0.23, the `summarise` metrics of a chunk that reads only buffer points were −9999, `count` included, and a chunk emptied before `summarise` gave no value (`summarise_metrics_buffer_only`, `summarise_metrics_empty_chunks`); a `summarise` followed by a stage that empties a chunk had its rows misplaced (`summarise_metrics_emptied_chunk` at `d106d8a4`: counts of 1,477 and 0 for 539 and 1,477). Since v0.23 (lasR issue 249) every chunk whose area counts gives one row: 0 for `count`, `null` for the other metrics | No longer a deviation: as lasR v0.23 (ST-3, D25). Draft 4 gave no value for a chunk without core points | Kept for its number; lasR no longer gives −9999 |
| V37 | `set_crs` on a source with GeoTIFF keys writes the new WKT and keeps the source's keys: the file holds two CRS (`set_crs_geokeys_source`) | Only the new CRS (IO-26) | One CRS per file |
| V38 | `add_rgb` creates `R`, `G`, `B` as 16-bit signed integers with a scale of 0: values set later are written 0 (`add_rgb_edit`) | `u16` with a scale of 1 (DM-2, ST-7) | Values are kept |
| V39 | A class of 32 or more written into formats 0 to 5 is replaced by the class of the point before it (LASlib) (`remove_attribute_flag`; `classify_with_csf` with `class` 40 on `MixedConifer.las`, of format 1: `summarise` counts 8,833 points of class 40, and the file that `write_las` makes behind it has none, run in the reference image) | Format 6 or more when a source has it (IO-25, V47); otherwise, as for every value that does not fit its field, an error that names the attribute and the value when the point is written | No silent change |
| V40 | Partial floating-point results of chunks, such as the `area` of `summarise`, are merged in the order threads finish: their last bits depend on the threads (`processing_concurrent_files`) | Merged in chunk order (EN-21, EN-31) | Same result for any thread count |
| V41 | A CRS made of user-defined GeoTIFF keys is reported with the code 32767 and an empty WKT (`crs_geotiff_user_defined`, `write_las_extra_bytes`), also when key 2048 holds the EPSG code of its geographic base (`crs_geotiff_custom_projection`: keys 3072 = 32767 and 2048 = 4269) | No code (DM-36) | 32767 is not an EPSG code |
| V42 | `-keep_every_nth` counts along the stream LASlib reads: in a chunk that reads several files, the points kept depend on the order of the files (`reader_keep_every_nth_query`: 1,730 points for 1,745) | By record number in each source (FX-8) | Independent of the order of reading |
| V43 | Until v0.23, `write_las` aborted the process on the extra bytes of `extrabytes/all_types.las`, which hold types 0 and 24: LASlib's attribute constructor throws a bare `throw` for them; it also aborted on lasR's fixture of type 0 and crashed when it read the one of type 13 (lasR issue 320, run at `d106d8a4`). Since v0.23 (lasR issue 320) lasR skips the descriptors of types 0 and 11 to 30 when it reads, and writes neither them nor their bytes, nor the bytes that no descriptor covers: 122 bytes per record instead of 136 (`extrabytes_all_types_write`), 24 instead of 28 for its own fixtures of the issue (`extrabytes_datatype0_write`, `extrabytes_deprecated_write`) | Writes them as opaque bytes with their descriptors unchanged (DM-3, IO-23, D26) | No bytes of a source are lost silently |
| V44 | `skew` and `kurt` are computed from deviations to a mean rounded to 32 bits: `skew` differs from the moment by up to 0.0084, and cells whose true `skew` is 0 get up to ±0.0055; `kurt` by up to 0.016 (`rasterize_all_metrics`: 673 cells of `z_skew` and 167 of `z_kurt` beyond a relative 1e-5; `rasterize_metrics_sparse`) | Mean and moments in 64 bits, the result rounded to `f32` (FX-11, FX-12). Tests compare these bands with that computation in the cells listed, not with lasR's values | The moments are correct |
| V45 | In a reader that holds circles and rectangles, every rectangle that follows a circle is tested as the circle inscribed in it: the flag of the circle is never reset (`Stage::set_chunk`), so with `concurrent-files` which rectangles are affected depends on scheduling (`hw_reader_circles_and_rectangles`: 249 and 516 points for the 317 and 654 of the rectangles; `area` uses the rectangles) | Each query is tested against its own shape (DM-22) | The query the user asked for |
| V46 | Unsigned 64-bit extra bytes from 2^63 on are read as 0, or as the offset of a scaled attribute (`summarise_extrabytes_conditions`: 7 and 0 points for 50; `t7_raw == 0` keeps 45 points for 2, run in the reference image) | Read as `u64` (DM-1, DM-3) | Values are kept |
| V47 | Without `pdrf`, the format follows the attributes present only: when the attributes that need format 6 are absent or removed, lasR writes formats 0 to 5 from sources of format 6 or more and changes values silently: classes (V39), scan angles rounded to degrees, scanner channel and overlap lost; return numbers above 7 were already changed on read (V29) (`remove_attribute_flag`) | Format 6 or more when a source whose points the file receives has it, decided at plan time (IO-25). DM-38 then applies to more pipelines: a source of format 6 whose CRS is known only through GeoTIFF keys that give no WKT (user-defined keys, a vertical key, a code outside the EPSG table) makes the run fail before reading | No silent change of values |
| V48 | With `version` below 1.4 and no `pdrf`, the format is inferred from the attributes. When that gives a format the version does not allow (6 or more below 1.4, 2 or 3 with RGB below 1.2), or when a source holds an extended record other than the projection records and the version is below 1.4, the run fails when the file is opened, after the run has started: `version` and `pdrf` are checked against each other only when both are given (`api.cpp`, `LASio.cpp`) (`write_las_version_only`) | The version restricts the choice to the formats it allows: the first of them that fits `gpstime` and RGB, the attributes without a field dropped with a warning, values out of range errors; a record that must be extended with a version below 1.4 is an error at plan time (IO-25) | An explicit version is honoured, and its errors are found before reading |
| V49 | The GUID and the file source ID are 0 in every written file (`formats_write_las` and the other cases tagged V49) | Those of the source for a file whose points all come from one by-file chunk, else 0 (D16, DM-8) | The file's values are kept |
| V50 | The `liblas` copy of the WKT record of a source is kept beside the WKT record lasR writes, so a file holds two WKT records (`write_las_ept_whole`, `write_las_ept_query`) | Dropped when a WKT record is written (D17, IO-23) | One WKT record per file |
| V51 | Bit 4 of the global encoding is set whenever lasR writes a WKT record, also in a LAS 1.2 file, whose specification reserves the bit | Set only in a LAS 1.4 file (D18, IO-26). As a WKT record makes the file LAS 1.4 (IO-25), lasr-rs writes no LAS 1.2 file that this row could touch; the cases where lasR sets the bit in LAS 1.2 are tagged V59 | As the LAS specification says |
| V52 | A source whose WKT record and GeoTIFF key records disagree is written with both, the WKT record and the copied keys, in formats 0 to 5 and in formats 6 to 10 (`crs_wkt_and_geotiff`: WKT 26917 and keys 32617; `crs_wkt_and_geotiff_pdrf6`) | The WKT record alone, with a warning (IO-26) | One CRS per file: LAS 1.4 lets formats 0 to 5 use "either GeoTIFF or WKT, but not both", and formats 6 to 10 "must use WKT" |
| V53 | A WKT longer than 65,535 bytes is written as a variable-length record whose length LASlib cuts to 16 bits (`LASheader::set_geo_ogc_wkt` with `in_evlr` false): the record holds the start of the WKT, and nothing is said: 34,466 bytes of a WKT of 100,001 and its NUL (`crs_wkt_evlr_long`), and none of one of 65,535 bytes | An extended record in a LAS 1.4 file, or an error at plan time with an explicit version below 4 (IO-25, IO-26) | No truncated record |
| V54 | `pdrf` 4, 5, 9 and 10 are written, with wave packet fields of 0 and no waveform data (records of 57, 63, 59 and 67 bytes, checked in the reference image on `Example.las`) | Refused at plan time (IO-25) | Wave packets are not kept (DM-4) |
| V55 | Scan angles are written without a range check: any value that the field holds, beyond ±90 degrees in formats 0 to 5 and ±30,000 steps of 0.006 degree in 6 to 10, and an unchecked conversion beyond the field (`LASpoint::set_scan_angle`: `I8_QUANTIZE`, `I16_QUANTIZE`). No corpus case has such an angle | An error that names the attribute and the value (IO-25) | Files within the range of the LAS standard |
| V56 | `skew` and `kurt` of values that are all equal are NaN (0 / 0), or ±1 and 1 when lasR's 32-bit mean differs from the values (`Metrics.cpp`, `moment`). No corpus case has such a cell | No-data (FX-11) | NaN and ±1 are not moments of equal values |
| V57 | `set_crs` with both a code and a WKT uses the code and ignores the WKT (`setcrs.cpp`) | The WKT, written as given; the code that ST-3 reports and IO-56 writes is the given code, with a warning when the root of the WKT carries another (DM-37) | Nothing the user gave is ignored |
| V58 | `set_crs` accepts every code of PROJ's database, vertical codes included (`set_crs(5713)` writes a file in the reference image), and refuses the others when the pipeline is parsed (`EPSG:999999`) | Only the codes of the EPSG table; any other is an error at plan time (DM-37, DM-40) | No CRS database beyond the table (D4, D19) |
| V59 | A CRS known as a WKT is written into a file of format 0 to 5 as a WKT record in a LAS 1.2 file, which LAS 1.2 does not define: PDAL 2.9 of the reference image reads no CRS from lasR's `wkt_vlr.las` (`crs_wkt_vlr`), with or without bit 4, and the same holds for the other cases tagged V59 | LAS 1.4, where formats 0 to 5 hold a WKT CRS with the WKT bit (IO-25, IO-26); with an explicit `version` below 4, GeoTIFF keys of the code that the WKT carries when the EPSG table knows it, else a refusal at plan time | The CRS can be read back (LAS 1.4 R15, "Coordinate Reference System Information") |
| V60 | The probe tile of an EPT source is the first tile with points in the key order of each hierarchy page, which is lexicographic (`10-0-0-0` before `2-0-0-0`), the pages visited breadth first. No corpus case shows it: the tiles of the fixtures agree | The tile with the lowest key, by depth, then x, y, z (IO-38, D21) | The shallowest tile is the smallest, and the order does not depend on how keys are written |
| V61 | The reader filter `head n` is ignored on an EPT source and on every stage other than the reader: lasR's EPT reader does not implement it, and its engine parses it as no condition on other stages, whose R builders refuse it only for `write_las` (`reader_head_ept`: 73,396 points for `head 100`; `reader_head_on_stage`: 73,403 points for `summarise` with `head 10`) | Kept as FX-16 says on every kind of source; an error at plan time on another stage (D24) | The same pipeline keeps the same points from every source; no filter is ignored without a word |
| V62 | The code of the root of a WKT is reported as `epsg` whatever its authority, as GDAL's `GetAuthorityCode` gives it: `AUTHORITY["ESRI","102100"]` gives 102100 (`crs_wkt_esri_authority`) | Only a code whose authority is EPSG is a code (DM-36, D27): `epsg` 0 | `epsg` names an EPSG code; the code of another authority would pass for one |
| V63 | A grid of more than 2,147,483,647 cells is refused ("Too many cells in this grid", `Grid.cpp` since v0.23), its cells being numbered with a C `int`. No corpus case reaches it | No such limit: columns and rows fit in 32 bits each (DM-28); a raster is limited by memory and by the raster store (DM-26, IO-57, D28) | A raster that the store can hold is not refused for the width of an index |
| V64 | A WKT record that holds nothing before its first NUL is taken for the CRS, also beside GeoTIFF key records that hold one: the CRS has neither code nor WKT, `summarise` reports `epsg` 0 and an empty WKT, the raster gets no keys, and `write_las` copies the empty record beside the key records (`crs_wkt_empty_and_geotiff`, whose keys give 26917) | The record gives way to the key records: `epsg` 26917, the WKT of the EPSG table, the keys in the raster; the empty record is not written (DM-35, IO-23, IO-26, D30) | An empty record declares nothing; the keys hold the CRS the file declares |
| V65 | A raster whose CRS is a compound WKT with a code on its root only gets the GeoTIFF keys GDAL writes, which find no code on the parts: keys 3072 and 4096 hold 32767 and key 2048 the code of the geographic base (`crs_wkt2_compound_root_code`: 4289) | The codes of the parts that the EPSG table gives (D29), as keys 3072 and 4096 (28992 and 5709; IO-56, D31) | The keys name the CRS the source declares |
| V66 | The CRS is set from GeoTIFF key 3072, then from the WKT of an ordinary record; a WKT in an extended record is read only when the CRS is not valid by then (`LASio.cpp`). So with valid keys and an extended WKT record lasR takes the keys (`crs_wkt_evlr_and_geotiff`: `epsg` 32617, GDAL's WKT of 32617, the raster's key 3072 = 32617, a written file with the key records and that WKT, without the extended record), and with an ordinary WKT record that GDAL cannot read and an extended one that it can, lasR takes the extended one (read in lasR's code; no corpus case) | The first WKT record that holds something before its first NUL, ordinary before extended, kept even when it cannot be parsed, before the key records (DM-35, D32): 26917 for `crs_wkt_evlr_and_geotiff`, and no code for the other file | The WKT record is the CRS a LAS 1.4 file declares, wherever it sits |
| V67 | An extra-bytes attribute is added under its own name and its values written into the first attribute of that name: two attributes of one name both show the values of the second; one named `Intensity` replaces every intensity; one named `X` sets every X and loses every point; one named as a flag loses its values to the flag; `gpstime`, `NIR` and `R` in a format without them are shown, `Overlap` lost, `ScannerChannel` hidden (run in the reference image on files made in `crates/lasr-io/tests/las/defects.rs`, `extra_bytes_where_the_specification_is_silent` and `names_of_las_are_never_taken_by_extra_bytes`) | The first attribute of a name is read; the others, and those named as any canonical attribute or flag of DM-2, are carried as opaque bytes with their descriptor, with a warning (DM-3, D34) | No value is lost, and the attributes of DM-2 keep their storage |
| V68 | A header scale of 0 is read with a warning, every coordinate becoming the offset; an extra-bytes descriptor whose scale is 0 reads every value as the offset; without a warning, a header X scale that is not a number gives 100 points whose X is NaN, and an infinite Y scale or an infinite Y offset gives 0 points (run in the reference image on copies of `formats/las1.2_pdrf1.las`; `defects.rs`, `other_forms_are_refused_with_what_was_expected`, `extra_bytes_where_the_specification_is_silent`) | An error that names the field for the header; the attribute carried as opaque bytes for a descriptor (IO-24, DM-3, D35) | The values of the file are not replaced by a constant |
| V69 | A point record length shorter than the format needs: LASlib warns ("point size 27 too small by 1 bytes for point type 1. assuming point_size of 28") and reads records of the format's length, right when only the field is wrong, misaligned when the records are short, failing after 96 of 100 points for records of 27 bytes and after 71 for 20 (`defects.rs`, `a_short_record_length_is_read_when_the_size_proves_it`) | The records are read at the format's length when the size of the point data is the count times that length, with a warning that the size is the only evidence; else an error before any point is read (IO-24, D36). Shorter records followed by stray bytes of the same size are read misaligned, as by lasR | Records whose size does not fit the format are refused before any point is read; where the size fits, it is the best evidence a reader has |
| V70 | A version other than 1.0 to 1.5 is read with a warning ("unknown version 2.0 (allowed 1.0-1.5)"): a file marked 2.0 with a header of 227 bytes gives all its points; a file marked 1.6 is read as LAS 1.5, and a header of 375 bytes is then refused ("header_size should at least be 393") | Refused, with a message that names the version (IO-22, D37) | No such version of LAS exists, and LAS 1.5 is refused (D14) |
| V71 | Extra-bytes descriptors in an extended record replace those of the variable-length records (`init_attributes` in `lasreader_las.cpp`, lines 1401 to 1404 at the reference): with a descriptor in each, lasR shows the attribute of the extended record (`defects.rs`, `ordinary_descriptors_come_before_extended_ones`); with two extended records of a descriptor each, `p` then `q`, and none in a variable-length record, lasR shows `q` alone, read from the bytes of `p` (`several_extended_records_are_read_one_after_the_other`) | Those of the variable-length records; those of the extended records, read one after the other as those of variable-length records are, only when no variable-length record holds a whole descriptor (DM-3, D38) | The extended records of a file are not listed when it is opened only to look for descriptors that the variable-length records already give |
| V72 | Every typed extra-bytes attribute that the point records do not hold whole is kept in the schema and reads as 0 (`LASio.cpp`, `populate_header`, lasR issue 117): a file whose descriptors declare thousands of them gives a point thousands of attributes (read in lasR's code; the file of 13,640 is made in `crates/lasr-io/tests/las/hostile.rs`, `many_descriptors_the_records_do_not_hold`) | At most 16 read as 0, the others dropped with one warning that counts them (IO-24, D39) | What a read allocates stays bounded by what the file holds |
| V73 | A LAZ file of point-wise chunks (formats 0 to 5) whose header counts fewer points than its chunks hold, the count ending within a chunk, fails at the end of the read: "'chunk with index 2 of 5 is corrupt' when reaching end of encoding" for a count of 40, and "index 4" for 95, of a file of 100 points of format 3 in chunks of 30 (LASzip checks where the next chunk starts once the last point counted is read); a file of layered chunks reads the count. A count one above the points of such a file fails too: "'end-of-file during chunk with index 3' after 100 of 101 points". Run in the reference image on copies of `tests/golden/laz/made/laszip-chunk30/formats_las1.2_pdrf3.laz` and `formats_las1.4_pdrf6.laz` | The count is read, whatever the chunks, with a warning when whole chunks lie beyond it (IO-24, D42); a count above what the chunks hold is an error (`laz_reads.rs`, `counts_against_the_chunks`) | IO-24 reads the count, as lasR does for layered chunks and for uncompressed files |
| V74 | A LAZ file of formats 0 to 5 whose items are of version 1 (LASzip 1.x) and whose points have extra bytes is read, as `laszip` reads it: `write_las` gives back the records of the source (run in the reference image on `tests/golden/laz/made/laszip-items-refused`, files that LASzip's encoder wrote). PDAL 2.9 gives wrong values from the second point on | Refused when it is opened, with an error that names the cause (IO-29, D41; `laz_limits.rs`, `extra_bytes_of_version_1_are_refused`) | `laz` 0.14.0 decodes these extra bytes with the code of version 2, and every value of the file is then wrong; the files are rare, and `laszip` decompresses them |
| V75 | A LAZ file of formats 6 to 10 whose items are of version 2, which LASzip calls that of its prototype (`lasreadpoint.cpp`), is read as version 3 (run in the reference image on a copy of `tests/golden/laz/made/laszip-chunk30/formats_las1.4_pdrf8.laz` relabelled 2) | Refused when it is opened, with an error that lists the items (IO-29, D47) | `laz` has no such version, LASzip has no encoder for it, and no such file is known to check a reader on |
| V76 | A LAZ file of formats 4 and 5 whose WAVEPACKET13 item is of version 2 is refused: "WAVEPACKET13 has version > 1" (run in the reference image on a copy of `tests/golden/laz/made/laszip-chunk30/formats_las1.3_pdrf5.laz` relabelled 2) | Read as version 1, which it is (IO-29, D47; `laz_limits.rs`, `wave_packets_that_the_laz_crate_labels_version_2_are_read`; `laszip` gives back the records of the source from copies of `tests/data/laz-crate` relabelled 1) | The encoder of `laz` writes this label, so files that programs built on it wrote exist, and their values are read exactly |
| V77 | A LAZ file whose points carry any number of extra bytes, up to the 65,535 bytes of a record, is read (LASzip checks no limit, `LASzip::check` in `laszip.cpp`; `laszip` wrote and read files of 60,000 in the review) | Refused when it is opened above 4,096 extra bytes (IO-29, D48; `laz_limits.rs`, `more_than_4096_extra_bytes_of_a_laz_file_are_refused`); an uncompressed file has no such limit | The decoder holds models for each extra byte on each thread: a file of 4.8 MB took 8.8 GB on 16 threads |
| V80 | GDAL, through which lasR reads S3, takes `AWS_DEFAULT_REGION` before `AWS_REGION`, `AWS_DEFAULT_PROFILE` before `AWS_PROFILE`, and `AWS_CONTAINER_CREDENTIALS_FULL_URI` before the relative one (`port/cpl_aws.cpp` of GDAL 3.8.4, the version of the reference image, and of 3.12.0; for V81 to V84 both versions too, unless one is named) | The other way round (IO-19, IO-21) | The order AWS documents, and that of its command line |
| V81 | Without a region, GDAL signs for `us-east-1` at the endpoint of that region; refused, it goes on with the region or the endpoint that the error of S3 names, whether or not a region was set, at any endpoint and without a word | The region that the bucket reports, in `x-amz-bucket-region` or in the body of the refusal, is followed too (IO-21), with a warning when another one is set, and at a custom endpoint only when none is set (D98). An endpoint that an error names is never followed | The buckets that lasR reads are read, and the user learns that the region is set wrong; at another store the setting is the user's; signed requests go to S3's own hosts and to those that the user names |
| V82 | GDAL takes roles and web identity tokens; 3.12.0 also takes single sign-on and `credential_process`, which 3.8.4 passes over; GDAL asks version 1 of the EC2 metadata service when version 2 does not answer, reads its own `CPL_AWS_*` options, and does not read `AWS_SHARED_CREDENTIALS_FILE`; 3.8.4 does not know the token of the container endpoint, so that EKS Pod Identity does not work with it | Roles and web identity are refused by name, a role also where GDAL would use the static keys of its profile; single sign-on and `credential_process` are refused without keys and passed over with a warning beside them (IO-20, D51, OQ-11); version 2 only; no `CPL_AWS_*` option is read; the token and `AWS_SHARED_CREDENTIALS_FILE` are | Out of scope for version 1; version 1 of the service has no protection against forged requests |
| V83 | GDAL ignores `AWS_ENDPOINT_URL`, `AWS_ENDPOINT_URL_S3`, `AWS_EC2_METADATA_DISABLED` and the endpoint of a profile, whose keys it then sends to AWS, and applies `AWS_HTTPS=NO` to S3 itself; `AWS_S3_ENDPOINT` takes a URL from 3.11 on, not in 3.8.4 | The variables and the endpoint of the profile (D52) are read, and a URL is taken; `AWS_HTTPS=NO` holds for `AWS_S3_ENDPOINT` alone, which includes `s3.amazonaws.com` given there (IO-19, IO-21) | The settings of the AWS tools; requests signed with the keys of another store do not go to AWS; a session token does not cross the network in the clear because a variable meant for another store is left |
| V84 | GDAL takes any word other than `NO`, `FALSE`, `OFF` and `0` for yes, reads on when a shared file is damaged, goes on to the next source when a profile or a file that is named is missing or when a key stands alone, but for a secret alone in the environment, and with `AWS_VIRTUAL_HOSTING=TRUE` puts a bucket name with dots in the host | Errors that name the variable, the file or the profile (D50, IO-21); such a bucket is always in the path | No certificate of S3 matches a host name with the dots of a bucket |
| V85 | The intervals LASlib takes from a `.lax` file can miss points of the region. A rectangle whose east or north edge is on a cell line leaves out the cells that begin there (lasR grows its regions by 1e-9 before it asks). Points outside the tree are put in its outermost cells, and a region beyond the tree, or a circle that reaches such a cell only beyond it, does not select them: points outside a stale header box, and, with a correct one, points at the edges when the cells are near or below the spacing of 32-bit numbers at the coordinates, so that the edges of the tree are rounded inwards (lasR's cells are 10 m or more; another writer's may not be). Intervals are ordered by the lower 32 bits of their first record, and one that then comes before its predecessor is dropped: of the records 100 to 200 and 4,294,967,301 to 4,294,967,310, only the latter are read. A cell without interval selects record 0. Each case was run in the reference image, those of the outermost cells by the reviewer of P1-10 (`tests/golden/lax/defects.txt` has the others) | A region holds its edge; an outermost cell extends beyond the tree; records are ordered by 64-bit numbers; a cell without interval selects nothing (IO-48). For the regions lasR asks for, the intervals are LASlib's: 793 regions of 13 files, the `bcts` and benchmark tiles among them (`crates/lasr-io/tests/lax`). Elsewhere they hold every record of LASlib's but in one case that lasR never asks for: for a box without width or height on a cell line LASlib gives the cell before the line, lasr-rs the one after it, which has the points on the line | An indexed read gives the points of the whole file filtered by position |
| V86 | A `.lax` file that is damaged fails the run when the catalog is built ("(LASinterval): reading number of points in cell"). One whose intervals end well beyond the points hangs lasR, on LAS and LAZ, on one thread and on 8: it waits for the last record of an interval, which it never reaches (one record too many does not hang it). One of another file is used, and points are lost without a message: a rectangle of `Topography.las` that holds 1,522 points gives 0 with the index of `Megaplot.las`, 741 with a tree moved by 40 m, 1,519 when every other cell is missing. Of a cell and another above it that are both listed, one is read, the first or the second as they lie in the file. A cell listed twice is read once, with a warning; an interval format of version 2 is read as version 1 (`tests/golden/lax/defects.txt`). | None of these indexes is used: a warning says why, and the file is decoded whole. A read that shows a point outside the cell its index puts it in is an error (IO-48) | A wrong index that is noticed costs time, never points |
| V87 | Files of different scales are read in the scale of the first (`LASreaderMerged`), and the region is tested on the converted coordinates, but the index is asked for the region as it is: a point that rounding carries into the region from a cell that the region does not touch is lost. Two files of scales 0.25 and 0.01, a rectangle from x = 2.25, and a point at 2.15 that becomes 2.25: 4 points without a `.lax` beside the second file, 3 with one (`tests/golden/lax/defects.txt`) | The point is tested on the coordinates of the file (DM-23, D136), and the cells within half a step of the scale read into are selected too (IO-48) | An indexed read gives the points of the whole file read into that scale and filtered by position |
| V90 | The name of an extra-bytes attribute is cut to 31 bytes without a word (`strncpy_las` in `LASattribute`), also when two names become the same (run in the reference image on `formats/las1.2_pdrf3.las`; no corpus case) | A name of 32 bytes is written whole; a longer one is cut with a warning, and two that become the same are an error at plan time (IO-23, D60) | No attribute is lost or hidden silently |
| V91 | More than 341 extra-bytes attributes are written without any descriptor: `update_extra_bytes_vlr` gives up when they do not fit in one record, and `LASio::init` does not look (run in the reference image on `formats/las1.2_pdrf3.las`; no corpus case) | Several extra-bytes records (IO-23), which lasR and, in LAS 1.4, PDAL read (`extra_342_attributes.las` of `tests/golden/written`, LAS 1.4; PDAL shows no extra-bytes attribute of an older file, V93) | The attributes keep their names and types |
| V92 | Only `R` decides whether a format with colours is chosen: a file whose `R` was removed loses `G` and `B` (`LASio::init`, run in the reference image on `formats/las1.2_pdrf3.las`; no corpus case) | Any of `R`, `G` and `B` (IO-25, D63) | No silent loss of values |
| V93 | A file of formats 0 to 5 with extra-bytes attributes is LAS 1.2 (`write_las_extra_bytes`, `add_attribute`, `add_attribute_twice`, `add_attribute_types`, `defect_malformed_extrabytes`, `extrabytes_datatype0_write`, `extrabytes_deprecated_write`). PDAL 2.9 shows none of the attributes of a LAS 1.0 to 1.3 file unless it is told their types; lasR and LAStools read them (`extra_version_1.0.las` to `extra_version_1.4.las` of `tests/golden/written`) | LAS 1.4, unless a version is asked for, which is then written with a warning (IO-25, D64) | The standard defines extra bytes only in LAS 1.4, and the attributes can be read back |
| V94 | More points than the 32-bit count of a version below LAS 1.4 holds are written, with a warning ("too many points in LAS 1.2 file. limit is 4294967295"), under a count of 4,294,967,295, and the run succeeds (run in the reference image: 4,294,967,296 points of format 0, read from a LAS 1.4 file and written without `version`; no corpus case) | An error when the point is written, which asks for `version` 4 (IO-25); the plan is to pick LAS 1.4 when the catalog shows that the count can pass the limit (D61) | No file whose header miscounts its points |
| V95 | Bit 4 of the global encoding is 0 in a file of formats 6 to 8 without a CRS (`formats_write_las`, `formats_write_laz`, `remove_rgb`, `add_rgb_existing`, `extrabytes_all_types_write`); PDAL 2.9 warns, "Global encoding WKT flag not set for point format 6 - 10" | 1 in every file of these formats (IO-26, D65) | As the LAS specification says |
| V96 | Bit 3 of the global encoding of a source, synthetic return numbers, is dropped (run in the reference image on a copy of `version_1.4.las` of `tests/golden/written` with the bit set; no corpus case) | Kept in a file whose points all come from that source (IO-26, D68) | The source said it of these points |
| V97 | Sources of GPS week time and of adjusted standard GPS time are written into one file without a word, every time as it is, under the bit of the first source (`write_las_gps_week_first`, `write_las_gps_adjusted_first`). PDAL 2.9 (`pdal merge`, and `filters.merge` with `forward=all`) writes the mix too, with the bit 0 in both orders. `las2las -merged` warns: with the week time first it reduces the adjusted times to seconds of a week, with the other first it writes the week times unchanged under the bit of the adjusted. `lasinfo` warns "range violates GPS week time" of the files whose bit is 0 (run in the reference image) | Refused before reading, unless the file does not keep `gpstime` (IO-27, D137) | No reader can tell the times of the two apart |
| V100 | A feature of a VPC whose `pc:count` is 0 stays in the catalog: its box counts in the box of the catalog, and its points are read when the file has some (run in the reference image on `edges/tiles.vpc` with the count of one tile, then of both, set to 0: 234 points each time, as without the change) | Its file is opened when the catalog is built: left out with a warning when the header counts 0 too, else read with the count and the box of the header, with a warning (IO-44, D72) | An empty tile, whose box may be all zeros, does not stretch the catalog, and no point is lost to a stale count |
| V101 | A VPC is refused when its `stac_version` is not `1.0.0`, when `pc:count` is absent or when `pc:count`, `proj:wkt2` or `proj:epsg` is `null` ("type must be number, but is null"); a `pc:count` of -1 is read as 2^64 - 1; the file of a feature is its first asset by name, an overview named `a_overview` before `data`, which it then opens (run in the reference image on variants of `edges/tiles.vpc`) | STAC 1.x is read, `null` is an absent value, a missing `pc:count` is read from the header of the file, a negative one is an error, and the asset is the one named `data` or with that role (IO-46, IO-47) | STAC writes `null` for a CRS without code, and names the data asset |
| V102 | A `proj:wkt2` of whitespace is the CRS, without code, also beside a `proj:epsg`; without `proj:bbox` the CRS of a feature is that of its file, whatever the VPC declares; `proj:code` is not read; a `proj:epsg` that says otherwise than the WKT, a WKT that cannot be read, and a file whose CRS or count is not that of the VPC are passed over silently (run in the reference image) | A blank `proj:wkt2` gives way to the codes, `proj:code` among them; the CRS a VPC declares stands; warnings say when forms, or the VPC and the file, disagree (IO-46, IO-47, DM-35, D70) | A blank text declares nothing (D30); a source of a VPC has the CRS the VPC declares, and a wrong one is not silent |
| V103 | Extensions are read in lower or upper case only: `x.Las` is an unknown file type, and is passed over in a directory, as is a link to a file that does not exist; `x.VPC` is unknown (`FileCollection::parse_path`; run in the reference image but for the last) | Extensions are read in any case, and a link to nothing is a source that cannot be read (IO-43, IO-44) | No file of a directory is left out silently |
| V104 | A file whose header has a minimum above its maximum gives a warning ("invalid bounding box") and 0 points; one with an X edge that is not a number gives all its points and an area of 0, one with an infinite edge a null area; a VPC feature whose `proj:bbox` is inside out is left out silently (110 of 234 points; run in the reference image on copies of `edges/tiles/west.las` and `edges/tiles.vpc`) | An error that names the file or the feature (IO-44, D71) | No chunk can be made of such bounds, and no point is lost silently |
| V105 | A file of a VPC that does not exist is left out without a word when a neighbour covers its box (116 of 234 points, exit status 0), and so is one whose `href` is a `file://` URL or is percent-encoded; with other boxes the run fails when the chunk is reached (run in the reference image) | An error that names it when the catalog is built (IO-44) | No tile is lost silently, nor found missing hours into a run |
| V106 | A file given twice is read twice, each of its points counted double (226 for a file of 113); under two spellings, `west.las` and `./west.las`, each chunk reads the other copy too: 452 points (run in the reference image) | The run is refused, with both names (IO-43, D73) | Double points corrupt counts and densities |
| V107 | `write_vpc` writes `proj:bbox` with 3 decimals whatever the unit. For a copy of `Example.laz` in EPSG:4326 the box is the point (-83.132, 47.366), 41 m from the data, and lasR then reads 0 of its 30 points from that VPC, without a word (run in the reference image) | A warning gives the edge that is the farthest from the header's once the file is opened (IO-47); points outside the declared box are kept (DM-24) | A VPC that lasR wrote is read without losing points, but for a query that does not meet the declared box (D190) |
| V108 | A remote `.vpc` is refused, "Unknown file type" (run in the reference image), as is a remote directory | A remote `.vpc` is read, its hrefs resolved against its location (IO-41, IO-43); a remote directory is refused with a message that says it cannot be listed | A VPC beside its tiles is how a remote collection of files is described |
| V110 | In a file whose GeoTIFF keys hold valid codes and whose WKT, in an extended record, is longer than 100,000 bytes, the codes are those of the keys: lasR takes the keys first (V66), `epsg` 26917 for keys of 26917 (seen in the reference image; no corpus case). Without keys such a WKT gives `epsg` 0, since GDAL refuses it (`OGRSpatialReference::importFromWkt`; the configuration option `OSR_IMPORT_FROM_WKT_LIMIT=NO` lifts the limit), and nothing is said (`crs_wkt_evlr_long`) | The WKT is the CRS also when it is too long to be parsed (DM-35, D32, D75): it hides the codes that the keys hold, `epsg` 0, with a warning that says that no code is read. Without keys, the codes and the text are those of lasR | The WKT record is the CRS that the file declares; that its codes are not read does not make the keys right |
| V113 | A COPC node whose parent has no entry in the hierarchy is left out without a word, of the whole file too: LASlib goes down from the root node (`COPCindex::query_intervals` in `lascopc.cpp`). Without the entry of an empty node, a file of 100 points gives 93; PDAL 2.9 gives 93 too (`tests/golden/copc/damaged/parent-left-out.json`) | Every node listed is read (IO-34; `damaged.rs`, `nodes_whose_parent_is_not_listed_are_read`) | No silent holes |
| V114 | A COPC query leaves out points that rounding to the scale of the file carried over the edge of the cube of their node: LASlib tests the bare cube against the region, grown by 2e-8. Of a file that PDAL wrote with a scale of 0.25 from coordinates of 0.01, lasR and PDAL 2.9 read 371 of the 439 points of a rectangle (`tests/golden/copc/coarse.json`). Points beyond the root cube, in the nearest node, are left out in the same way by both (`clamped.json`) | The cube is taken one stored step larger, and without end at the sides of the root cube (IO-34, D85) | No silent holes |
| V115 | A COPC hierarchy whose counts do not add up to the header's, or with a page out of the record that holds it, is dropped with a warning: the file is read as an ordinary LAZ file, its queries by testing every point, and a depth limit is an error ("queries with a depth limit are restrited to COPC files"; `tests/golden/copc/damaged/node-left-out.json`). A rectangle that needs only the page which lacks a node of 2 points gives its 15 points; PDAL 2.9, which adds nothing up, gives 14 (`node-left-out-of-a-page.json`) | A local file is read the same way, with a warning, once the planner is built (P2a-3); a remote file is an error that names the damage (IO-34, D84). The reader gives that error for both | Nobody downloads a whole remote file unasked |
| V116 | A COPC node that holds the points of another place is not seen: with the places of two nodes exchanged, a rectangle gives 40 of 47 points without a word, in PDAL 2.9 too (`tests/golden/copc/damaged/nodes-swapped.json`) | An error when a node holds a point outside its cube and the query left out others, a warning when it left none out (IO-34, D86; `damaged.rs`, `nodes_with_the_points_of_others_are_seen`) | No silent holes; what is not decoded cannot be checked |
| V117 | A LAZ file whose COPC info record is not its first variable-length record is read by its hierarchy, depth limits included (`tests/golden/copc/damaged/info-second.json`): without a word when the LASzip record alone is before it, which LASlib takes out of its list first, and with a warning ("COPC VLR info should be the first vlr") when another is, such as a WKT (both run in the reference image). PDAL 2.9 refuses the file | A LAZ file like any other (IO-32) | The COPC specification places the record; every point is read, and a depth limit is refused as on any LAZ file |
| V120 | The `hierarchyType` of an `ept.json` is not looked at, by lasR or PDAL: a dataset that says `gzip` is read when its pages are JSON. A `null` `srs`, or codes written as numbers, stop lasR; PDAL reads both | A `hierarchyType` other than `json` is refused (IO-37); a `null` `srs` is none, and a code may be a number | The form a dataset declares is the one it is read in; no more is refused than needs be |
| V121 | A node listed in two hierarchy pages is read twice: 3,708 points for the 3,002 of the synthetic dataset with `2-2-0-0` in both its pages (run in the reference image). PDAL reads 3,002 | Read once (IO-39) | No point counts twice |
| V122 | A page that gives −1 for its own node crashes lasR (segmentation fault), and PDAL had not ended after 60 s (run in the reference image) | The page cannot be read (IO-39): an error, or left out with `--allow-missing` unless it is the root | EN-42 |
| V123 | What a hierarchy page says without meaning is passed over in silence: with a count of −2 for `2-1-1-0`, 2,155 points of 3,002; of a key given twice the last count holds, and a last count of 0 loses the node (2,454). PDAL refuses a count of −2 ("Invalid point count for key") and crashed on the key given twice. A page that lists a node not below its own, or leaves its own out, is taken as it is: 801 of the 1,648 points of a box, and 1,648 of 3,002 points (PDAL too), without a word. A page that is not JSON, or a tile that is cut, stops the run, where one that is missing gives a warning (run in the reference image) | The page cannot be read (IO-39), and not decoded is missing as not found is (IO-17) | No silent holes |
| V124 | The points of an EPT tile whose scale or offset are not the probe tile's keep their stored integers and are read with the probe tile's: Z up to 2,119.3 for 219.28 with one tile at a scale of 0.001 for 0.01 (run in the reference image) | Converted (DM-14, IO-40) | Right coordinates |
| V125 | An EPT tile of another point format than the probe tile's is read, and the attributes it lacks are 0 without a word: a probe tile of format 7 gives `R`, `G` and `B` of 0 to the 2,971 points of the others, of format 6 (run in the reference image) | The tile is refused, as a unit that cannot be read (IO-40, D90) | EPT gives a dataset one schema |
| V126 | An `ept.json` whose `bounds` are not a cube is read. Whole, lasR and PDAL give every point; a region goes by what each takes for the cubes, lasR the X side for all three, PDAL each side for itself, and PDAL gave 303 of the 417 points of one box and 6 of the 435 of another (run in the reference image) | Refused (IO-37, D94) | No silent holes |
| V127 | A tile that holds the points of another node, or that the hierarchy does not list, is not noticed, by lasR or PDAL: with two tiles exchanged a query of a region gave 0 of 10 points without a word (run in the review of P1-8) | An error when the query left out nodes, a warning when it left none out; and a warning when a hierarchy that was read whole counts other points than `ept.json` (IO-39, IO-40, D132, D133) | No silent holes; what is not read cannot be checked |
| V138 | A file that is read whole, a `.vpc`, an `ept.json`, a hierarchy page or a tile of an EPT dataset, is read whatever its length (read in lasR's code: `EPTio::read_file_contents` reads until the server ends) | Each kind of file has a maximum (IO-15, D109) | EN-42: a server that sends without end fills the memory |
| V139 | The search for the probe tile tries every tile that the hierarchy lists, whatever the failures (`EPTio::find_probe_tile`) | Stops after 16 tiles in a row (IO-38, D108) | 3,000 tiles that a server refuses took 3,002 requests, one after another; behind a signature that expired, a large dataset takes hours to fail |
| V140 | Forms of a pipeline document that no builder of lasR writes are passed over or changed without a word: text after the document is not read; a number with a fraction is truncated where an integer is asked for (`version` 2.9 writes LAS 1.2), one beyond the type wraps (`epsg` 4294970245 is 2949, `version` 260 is 4, `pdrf` 256 is 0, an `index` of 4294967298 is 2), and `true` is 1; `version` -1 and 255 stand for none; an entry of `filter` that is not a string is skipped; an unknown `strategy` runs on one thread; a `chunk` under 0 is none; an unknown `data_type` is an attribute without type, and aborts the process when a file is written; `keep_attributes` with `names` removes the attributes it names; of `name`, `names` and `keep` given together one is read; a negative `epsg` beside a WKT gives way to it (run in the reference image) | Errors that name the key (EN-50, D116) | A mistake in a document written by hand is found before anything is read |
| V141 | A reader whose lists of queries are empty, or `null`, reads the whole catalog (`reader_circles` with no centre: the 30 points of `Example.las`), and so does one that has `ycenter` or `ymin` without `xcenter` or `xmin`; empty lists of one kind beside a query of the other are passed over; lists of different lengths are read beyond the shorter ones (one million `xcenter` with one `ycenter` made 5 chunks) (run in the reference image) | Errors that name the lists (EN-50, D113) | A selection that came out empty does not process, and write, everything |
| V142 | `set_crs` with neither a code above 0 nor a WKT, a negative code included, removes the CRS of the source (`epsg` 0 and an empty WKT for 26917, run in the reference image) | An error (EN-50, DM-37, D114) | A code or a WKT that got lost does not lose the CRS |
| V143 | Values without meaning that lasR's builders write are used (run in the reference image, from pipelines made in R). `add_extrabytes(scale = 0)`: an attribute set to 5 reads 0 for `int` and `null` for `double`, and is written as 2147483647 or infinity under a scale of 0; with an empty name, a descriptor without name is written. `stop_if_outside` with a box inside out stops every chunk but those that span the inverted interval (`area` 0 for 5, 5, 1, 1). `write_las("")` writes a LAS file named `.txt` in the current directory, and lists `""`. A `buffer` under 0 loses points at the edges of the chunks when the pipeline streams (0 of 30 for -5 on `Example.las`, 200 of 242 on the edge tiles). A `zwbin` of 0 puts every point in the bin -2147483648, and a negative one mirrors the bins. A `default_value` of 1e39 is infinity. A radius of 0 or less and a rectangle whose minimum is above its maximum give 0 points and no warning | Errors that name the key (EN-50, D116) | Each loses points, or writes what nobody asked for, without a word |
| V144 | A `filter` on a stage that does not use it (`add_rgb`, `set_crs`, `info`) is ignored without a word, and an `output` on such a stage makes an element of the result that names a file never written (`filter` with `output` "x": `{"filter": "x"}`, run in the reference image) | An error for a condition; a warning, and no element, for an `output` (EN-8, EN-9, D112) | The stage would change points that the filter was meant to leave; the result names the files written |
| V145 | A metric given twice to `summarise` is `null` (`metrics` of `z_max`, `z_max` and `count` on `Example.las`: `z_max` is `[null]` for 978.34, run in the reference image): each name gets two rows for a chunk, and the first, which is empty, is kept | One array, with the values of the metric (EN-9, ST-3, D115) | The value the user asked for |
| V146 | Without `build_catalog`, the `buffer` of `processing` is truncated to an integer (2.5 is 2, run in the reference image; `execute.cpp`) | The number given (EN-5) | The value the user asked for; lasR reads that of `build_catalog` as given |
| V147 | An `info` or a `set_crs` before the reader crashes the process (signal 11, run in the reference image) | Accepted: they need no point (EN-1, 8.1) | No crash; the order means what it says |
| V148 | The `metrics` of a `summarise` are `null` when no chunk counts, every chunk being stopped or every query outside the catalog (`{"metrics": null}`, run in the reference image) | An object with an empty array for each metric (ST-3) | The arrays line up with the chunks that count, here none (D25), and the keys are always there |
| V150 | A metric name is split at its first underscore, so that no attribute or alias whose name holds one can be used (`gps_time_min` and `summarise_extrabytes_metrics`: "Invalid metric name"), and the text after the number of a function is ignored: `z_p99_junk` is `z_p99`, `z_above205_5` is `z_above205`, `z_p99_max` is `z_p99` (`summarise_metrics_name_tail`) | Split at the last underscore; text after the number is an error; `z_p99_max` is the maximum of an attribute `z_p99` (FX-10, D123). Refused too: `_max` and `_count`, metrics of no attribute, which lasR reads as 0 and as the number of points; `z_aboveinf`, `z_above0x5` and `z_p 50` | Every attribute can be used, and no part of a name is ignored |
| V151 | The text after a number is ignored in conditions and flags: `Z > 205 & Z < 210` and `Z > 205m` keep the points of `Z > 205`, `Z < 210 < 215` those of `Z < 210` (`filter_text_after_number`), and `-keep_class 2.7` those of class 2. The text before the operator is an attribute that is not there, 0 everywhere, whatever it holds, `<`, `>`, `=`, `!`, `&` or an operator in `%` included: `Z < 210 & Z >= -5` and `205 < Z <= 210` keep every point, `Z => 205` none. A condition without attribute reads 0, `nan` is a value (`Z < nan` keeps every point) and hexadecimal numbers are read. An argument that a flag does not take is ignored (`-keep_first 7`), and of two `head n` the last holds (all run in the reference image) | Errors that name the text (FX-1, FX-5, FX-16, D124). An extra-bytes attribute whose name holds one of these characters cannot be used in a condition | A condition that is dropped without a word gives wrong results |
| V152 | Above 2^24 points `aboveNN` counts in an `f32` that stops at 16,777,216, and the rank of `pNN` and `median` is computed in an `f32` that no longer holds every whole number, so that it is off by one value or more: past the last one, where lasR reads beyond its array, or short of it, where `p100` is not the maximum (by its formula for 2^24 + 1 values). For a tile of 45,243,335 points, `z_above-1000` is 0.3708 and `z_p100` is 0, with a `z_max` of 1806.35 (run in the reference image) | Every point is counted; the rank is computed in 64 bits above 2^24 values, and as lasR's below; `p0` and `p100` are the least and the greatest value (FX-11) | The results are correct, and no memory is read out of bounds |
| V153 | `-keep_every_nth` counts the points that the flags before it kept: `-keep_class 2 -keep_every_nth 5` keeps every fifth ground point (`flag_every_nth_after_class`: 467 points) | By record number in the source, whatever the other flags (FX-8) | Independent of the order of the flags |
| V154 | A signed 64-bit extra byte whose `f64` is 2^63, such as 2^63 - 1, is read as -2^63: the largest `i64` as an `f64` overflows when it is converted back (`PointSchema.cpp`, `AttributeAccessor::write`; `summarise_extrabytes_conditions`: 49 points for 50, `t8_raw`) | Read as it is (DM-1, DM-3) | Values are kept |
| V155 | An extra-bytes attribute named as an alias is read under its own name, which conditions and metrics give to the canonical attribute, so that its values cannot be used there: with one named `z`, `z_max` is that of Z (run in the reference image) | Read under a generated name, with a warning (DM-3, D120) | No alias is ambiguous, and the values can be used |
| V156 | `median` and `pNN` sort values that are not numbers with a comparison that gives them no place, and the result depends on where they stand; `max` and `min` of such values alone are infinite (`Metrics.cpp`; the first run in the reference image on `extrabytes/all_types.las` with 10 values of `t9_raw` replaced) | Not a number (FX-11) | The result does not depend on the order of the points |
| V157 | An infinite value of an extra-bytes attribute stored as `f32` is read as ±3.4028235e38, the largest `f32` (`AttributeAccessor::write` clamps); one stored as `f64` is kept. With `t9_raw` of `extrabytes/all_types.las` made infinite in two points, `== Inf` keeps none, and the maximum is 3.4028235e38 (run in the reference image) | Read as it is (DM-1): `== Inf` keeps two points, and a sum or a mean over both infinities is not a number | Values are kept |
| V158 | A point whose value is not a number is kept by every condition but `==` and `%in%`, since a condition says which points are dropped (run in the reference image on `extrabytes/all_types.las` with 10 values of `t9_raw` replaced) | Dropped by every condition (FX-1, D121) | A point without a height is not above 2 |
| V160 | The coordinates of the first file of a chunk's list give the scale of the chunk, and the others are rounded into it before the test of the chunk's box; so a point near an edge between chunks can be in two or in none. Of the 39 points of `edges/scales/fine.las` read with `coarse.las` in chunks of 10 m, two are counted twice and one never, beside one on the edge that is counted twice for V1 (`summarise_scales_chunks`, and `summarise_scales_y_chunks` along Y); in a raster the point can also change cell (`rasterize_scales_chunks`) | The owner and the cell are decided on the coordinates of the source (DM-23, DM-29, D136) | Each point is processed once |
| V161 | The buffer of a raster with a window is the larger of the cell and half of what the window exceeds it by, counted from the box of the chunk; the cells that a chunk writes reach beyond that box and miss points (`rasterize_window_chunks`: 118.5 where one chunk gives 102.17, in the two cells of one column) | The sum of the two, and `h` more for the cells of V162 (FX-15, D138, D142) | A chunk has all points of the cells it writes |
| V162 | With a window larger than the cell, the cells that hold no point of any file's box and that only a window reaches, around the files and between them, are empty in a run cut into chunks and filled in a run in one: 435 of 52,112 cells on the `bcts` tiles by file at 2 m with a window of 6 m (computed); `rasterize_l_shape_window` and `rasterize_l_shape_window_chunks` against `rasterize_l_shape_window_whole` | A chunk writes them too (DM-30, D142) | The raster does not depend on how the run is cut |
| V165 | Of several GeoTIFF key directories in one file the last is the CRS, with the warning "variable length records contain more than one GeoKeyDirectoryTag", whether they agree or not. A file with directories for EPSG:26917 and EPSG:32617 has the code 32617, and one with the two in the other order 26917; PDAL gives the first of each (both run in the reference image) | The first, with a warning when a later one disagrees (DM-35, D155) | As PDAL reads it, and the CRS does not change without a word |
| V201 | The centre of each square of a run by grid is rounded to 0.0001 (`Grid::x_from_col`), and its edges are half a `chunk` from it. For a `chunk` that is not a whole number they can lie beside the lines of DM-28, so that a square that only touches a file along such a line is a chunk or not: on `edges/cell_lines.las` a `chunk` of 2.8 makes 650 chunks and one of 100/3 makes 9. Whole sizes from 1 to 1000 and 12.5 gave no difference | The lines of DM-28, one `f64` for the two squares that share it (DM-21): 676 and 12 chunks | For some sizes that are not whole, a run has more or fewer chunks than in lasR, and as they are numbered in order, the later ones have other names and indexes, which per-chunk files are named by and `chunk_id_below` tests. Those that differ hold at most points on a line |
| V226 | The extension of the output of `write_las` picks one of the formats of LASlib, or none, and the result names a file that may not exist (run in the reference image on `Example.las`): `a.txt`, `a.xyz`, `a.tif` and `a.las.gz` hold text, `a.bin`, `a.qi` and `a.wrl` files of TerraSolid, QFIT and VRML, and `noext` and `o/` make LAS files named `noext.txt` and `o/.txt`. `a.copc.las` is written as `a.las`, but `b.COPC.LAS` under its name | Refused with the pipeline, but `a.copc.las`, as lasR (IO-52, OQ-166) | A name that is mistyped does not lose the points |
| V227 | A tag is looked for again in the text put in for another: the file `odd{XMIN}{CHUNKNAME}.las`, read for the output `n_*.las`, gives `n_odd339003odd339003{CHUNKNAME}.las` (run in the reference image) | The name of the chunk is put in as it is (EN-34) | A file keeps its name |
| V228 | Nothing says that two outputs are one file, or that an output is an input. Two stages that write `t.las`, also as `o/../o/t.las`, or `plain.las` and `*.las`, and two tiles `A/t.las` and `B/t.las` read for `*.las`, leave one file, listed twice, and the output `*.las` in the directory of the input `self.las` replaces it, 1,245 bytes by 2,429 (run in the reference image) | An error before reading (EN-35) | No file is lost without a word |
| V229 | A directory of the output that is not there is an error, for `write_las` once the first point is read (run in the reference image) | It is created (EN-36) | The run is not lost for it |
| V230 | Outputs are written under their final names from the first point, so that a run that dies leaves incomplete files under them. One whose `progress_file` cannot be opened aborts the process (`terminate`) after its first chunk, and left an output of 0 bytes (run in the reference image). The progress file is 100 once the last chunk is done, before merged files are finished (`execute.cpp`) | A temporary name until the file is complete (EN-37); a progress file that cannot be created is an error before reading, and 100 comes after the last commit (EN-48) | A file that is there is whole |
| V231 | `add_attribute` refuses an alias only when the points have its attribute: `t` or `gps` is added to points without GPS time (run in the reference image on a file of format 0), while a condition on that name means `gpstime`, which is not there (`map_attribute`): `N` added to points without NIR and set to 5 gives 0 for `N_max`, and `N > 3` writes no point (`Example.las`, run in the reference image), so that only writing the attribute works | An alias is refused in every case (ST-5) | An alias always means its canonical attribute (DM-5); the name depends on no source |
| V232 | An `add_rgb` that finds `G` or `B` and no `R` damages the points: after `remove_attributes` of `R`, a `summarise` counts 8 of the 100 points of `formats/las1.2_pdrf3.las` and 7 of those of `las1.4_pdrf8.las`, of `R` and `B` 3 and 3, of `R` and `G` 13 and 12. With `R` there, with the three removed, or with `add_attribute` in place of `add_rgb`, it counts 100 (run in the reference image); with `R` there it adds nothing, whatever else is missing (`PointCloud::add_attributes`, read) | The missing ones are added, and nothing else changes (ST-7) | Defect: points are lost |
| V253 | `write_las` per chunk creates and lists a file of 0 points for a chunk whose points the condition of the stage all leaves out, `filter = "Z > 100000"` (run in the reference image on `edges/scales`); a chunk of which the reader keeps none makes no file | No file for either (ST-9) | No empty files, as for V35 |
| V254 | A `write_las` to one file for the run writes a file of 0 points when the condition of the stage leaves none, and no file, without a word, when the reader keeps none (run in the reference image on `edges/scales`) | A file of 0 points for both, but none, with a warning, when no chunk gives a point and one failed (ST-9, OQ-199) | What runs next finds the file that the pipeline names, and not one of an earlier run |
| V269 | With a buffer, lasR v0.23 indexes each file that has no `.lax` beside it before it reads it, says so in a message, and writes the index into the directory of the file; when that cannot be written to, the run ends with an error (`cannot open file … for write`). Reading without a buffer it did neither (run in the reference image on LAZ files without an index, one directory mounted read-only) | Nothing is written beside the inputs, unless the pipeline has `write_lax` (IO-51); a file without an index is read by the boxes of its pieces (IO-49) | Inputs are often read-only or shared |
| V275 | `info` lists the internal byte `flags` among the attributes and counts it in the bytes of a point: 17 attributes and 31 bytes for a file of format 1. It writes a space after a count below 1,000, and "bytes per points". An attribute that a stage added stands after the flags (run in the reference image) | `flags` is not listed; its byte counts for the flags of the file, which are listed too: 16 and 30 (ST-2). No space follows a count; `Desc:` keeps the one behind it when an attribute has no description. All attributes stand before the flags, added ones too | The list is that of the attributes a pipeline can name |
| V276 | `info` prints `(null)` for the CRS of a file without one, of one with user-defined GeoTIFF keys and of one with a geographic key alone, with `m` as the unit of all three; for a projected key with a vertical one, the name of the projected CRS alone; `EPTF (v1.4)` for a dataset of EPT, which has no version (run in the reference image on `crs/none.las`, `geotiff_user_defined.las`, `geotiff_geographic.las`, `geotiff_projected_vertical.las` and `pdrf6/ept`) | `none`, `not known`, the name, or both codes; `units` where no unit is known, and for degrees; `EPT` (ST-2) | The text says what is known |
| V277 | For a query and for a chunk of a grid, `info` prints the box of the chunk with its buffer as the extent, for a chunk by file the box of the file with the buffer around it. As the points it prints those of all files that the chunk reads, whole, and, when no stage needs points or the run streams, those of the whole catalog for every chunk: 225 for each of two tiles of 113 and 112 without a grid, a buffer or a query. A run that loads points prints the count and the box of those that the chunk holds, its buffer included: 121 for each of these tiles, and for a rectangle with 4 points a density of `inf`. The density divides the one by the other: 83.4 for 2.9 with a circle of 3 m, 5.2 to 23.5 with a grid of 20 m and a buffer of 2 m (`pdrf6/dataset.las`), and 2.8e19 per m² for a chunk of a grid that is a point at the corner of the catalog (`edges/tiles`). For a dataset of EPT with a rectangle it prints the extent of the dataset with 748 points, of 3,002. Behind a `filter` that left no point, in a run that loads points, it prints 0 points and an extent of ±1.8e308. An area that prints as 0.0 gives a density all the same: 1066677946.9 points per m² for `scales/coarse.las` (all run in the reference image) | The extent, the count and the density of the source, whatever is left of its points (ST-2, D294); a density of 0 for an area of 0, as in ST-3 | Defect: a density of points that are elsewhere |
| V278 | `info` counts the nodes of a COPC hierarchy that hold no point: 150 for the 149 of `pages.copc.laz` | Nodes with points are counted (ST-2) | An empty node is no voxel with points |
| V283 | The points of a COPC file are written in the order in which its nodes lie in the file (`write_las_copc_query`) | By the keys of the nodes: depth, then x, y, z (FX-16). The points are the same | One reading order for COPC and EPT, which does not depend on the program that wrote the file |
| V287 | A point on an edge of the box of a file, on any of the four sides, can be in no cell: the edges of the grid (DM-28) are computed with `f64`, and one can lie inside the box by the last bits, which makes the point lie outside. A point at x = −20857.7 with cells of 0.1, whose grid ends at −20857.700000000004, and one at x = −262143.9 with cells of 0.3 are missing from `max` and `count` (run in the reference image) | Such a point, less than 1e-6 of a cell beyond the edge, is on it (DM-29, OQ-240) | Defect: a point is lost, for a difference that `snap` forgives at every other cell line |
| V291 | Tiles of 256 × 256 cells, the bands of a cell side by side (`INTERLEAVE=PIXEL`): seen in the rasters of the corpus | 512 × 512, each band in tiles of its own (IO-55, D275) | A band is read, and a tile compressed, without the others |
| V292 | GDAL writes the GeoTIFF keys of a raster from the EPSG code, with the names of the CRS and of its base and the codes of its units (keys 1026, 2049, 2054, 3076; `rasterize_metrics`), and user-defined keys for a CRS without a code of EPSG (`crs_wkt_esri_authority`) | The keys of the source, of revision 1.1 when they hold a vertical EPSG code, else the codes alone (keys 1024, 1025, 3072 or 2048, 4096), else the WKT in a `.aux.xml` (IO-56) | Names and definitions need a CRS database (D4). GDAL finds the same CRS |
| V293 | GDAL, through which lasR creates a raster, deletes the files `.aux.xml`, `.ovr` and `.msk` beside one that it replaces (run in the reference image on GDAL 3.8.4) | The same three, once the new raster is there, but no file that the run reads (IO-56, D276) | An input is not lost |
| V294 | The CRS of a VRT is the WKT 1 that GDAL makes (`rasterize_vrt`: without the vertical part, V22) | The WKT that is known, else the EPSG codes, with the vertical one (IO-58) | No CRS database (D4) |
| V295 | The window of `focal` shrinks to its centre when `size` is below the square root of twice the resolution, because the squared radius is compared with half a cell: at 0.1 m a `size` of 0.3 or 0.44, and at 0.25 m one of 0.6, give the raster back, and the disc of 9 cells would change 48,842 of 810,000 (`max` on `MixedConifer.las`, run in the reference image). At 0.45, and at 0.5 m and more, lasR has the disc | The disc for every size | Defect: a filter that does nothing |
| V296 | `triangulate` adds normal noise of 10⁻¹⁰ to every coordinate, from `std::random_device` (lasR issue 217), so that points on one circle and several points at one place are decided anew in every run. Two runs of a DTM of 1 m on 200 by 200 m of a benchmark tile differ in up to 4 of 40,000 cells, by at most 18 mm; two of a canopy raster of 0.5 m from first returns in up to 515 of 160,000 cells, by up to 26 m, and after `pit_fill` in up to 3,419: 2,529 places there hold first returns of several heights, up to 41 m apart (run in the reference image) | No noise; exact predicates and one rule for each case (QR-13, OQ-249) | Results that repeat (EN-40) |
| V297 | `transform_with` a matrix cuts coordinates off instead of rounding them: the identity moves 54,609 of the 73,403 points of `Topography.las` by a step (0.25 mm) in x or y, and 286 of the 81,590 of `Megaplot.las` in z (run in the reference image) | Rounded (ST-14) | Defect |
| V298 | `load_raster` puts the cells of a file on a grid through multiples of the resolution: with cells of 10 m whose origin is 4 m beside it, 55,871 of 73,403 points got the value of a neighbouring cell from `transform_with` with `bilinear` false. With an origin on the grid, square cells or not, none did (run in the reference image) | The grid of the file (ST-15, OQ-258) | Defect: heights from beside the point |
| V299 | `classify_with_csf` gives other classes with other thread counts: 8 threads against 1 change 6,802 of 1,601,917 points of a benchmark tile, 118 of 73,403 of `Topography.las`, 7 of 37,657 of `MixedConifer.las`; two runs with 8 agreed in one series and differed in 106 and 2 points in another, and those with 1 always agreed (run in the reference image). Its particles move their neighbours in a parallel loop without a lock (`Cloth::timeStep`, read) | The classes of one thread for every count (OQ-255) | EN-40 |
| V300 | `classify_with_ptd` sets every point of `class` to 1 before it starts, also those that its filter leaves out: with `keep_first()`, all 2,669 ground points of `Topography.las` that are no first return lose their class (run in the reference image). With 8 threads up to 25 of its 73,403 points get another class than with 1, and up to 15 differ between two runs with 8 | Points that the filter leaves out stay as they are (ST-19); the same for every thread count | EN-29, EN-40 |
| V301 | A filter on `classify_with_ipf` chooses the neighbours, and the class goes to all points: with class 2 as the filter, 65,231 points of other classes of `Topography.las` get it. With one on `classify_with_sor` no point gets the class, for `m` of 0, 1 and 3, where 31,954, 10,005 and 887 do without (run in the reference image; lasR's builders have no filter for the two) | The filter chooses the neighbours and what is classified (ST-17) | EN-29 |
| V302 | A chunk triangulates what lies within 20 of it, in the unit of the coordinates, and triangles made at its edge without the points beyond are used without a word. `Topography.las` in chunks of 100 m against the whole: a DTM of 1 m differs in 364 of 81,653 cells, by up to 2.74 m, and 162 cells have data in one only; with a buffer of 40 in 34 and 90, with 80 in 0 and 11, with 160 in none (run in the reference image) | 20 m in the unit of the CRS (D253), and a warning that counts the cells and points concerned, the 162 included (ST-11, D252) | The user learns that the buffer is too small |
| V303 | Until its pull request 316 lasR tested the circle in plain `f64`, and its author saw the triangulation run for ever on ground points of the survey CA_CarrHirzDeltaFires. The input is not published, and it was not found again: that code, built with GCC for x86-64 and partly with fused multiply-add, ended on 9 million small sets made for it, 22,000 of 2,000 to 10,000 points, 1,000,000 ground points of a benchmark tile, and 2,128 runs over 266,029 ground points of 19 places of that survey. No log of these runs was kept, only the counts | Exact tests, for which QR-13 shows that the triangulation ends | An argument instead of a test that would fail on the old code |
| V304 | `filter_grid` deletes the points that its filter leaves out, though the manual says of every filter that such points are left alone: with ground as the filter and cells of 5 m, 2,578 of the 73,403 points of `Topography.las` remain, all of class 2 (run in the reference image) | The same; EN-29 names the exception | A pipeline that keeps the lowest ground point of each cell means that |
| V305 | A radius given to `query_sphere` and `rknn` (`PointCloud.cpp`) goes to nanoflann as it is, where it is the square of a radius: `classify_with_ipf` with `radius` 20 looks 4.47 m far and classes all 113 points of `edges/tiles/west.las` with `n` 2 as noise, where within 20 m none has so few neighbours, and `geometry_features` and `neighborhood_metrics` look as far as the root too (run in the reference image) | A radius is a radius (SX-1). The stages that take one: OQ-259 | Defect; right only for a radius of 1 |
| V306 | Distances are computed on coordinates, whose rounding decides whether a point at the radius itself is inside, and which of several at the same distance is nearer: around 10 million points of a benchmark tile, in steps of 0.01, nanoflann finds 5,098 more points within 1 m than are nearer than 1.00 m, and in space the order of ties is that of the tree | Distances are computed on the stored integers (SX-2), and ties are in the order of the points (SX-4) | The result depends on no offset and no order of work |
| V307 | `knn` with a filter looks for more points until `k` match, but goes on counting from those of the search before: it returns fewer than `k`. `classify_with_sor` with `k` 8, `m` 0 and the filter `Z > 112`, which 41 of the 113 points of `edges/tiles/west.las` match, classes none, where 19 of these 41 are beyond their mean. When no point matches it doubles what it asks for until the memory is gone: the process was ended at 6 GB (run in the reference image) | The `k` nearest of the points that match, all when they are fewer (SX-1) | Defect |
| V308 | A point is in a triangle when it is within 0.00014 m of an edge (`EPSILON`, 2e-8, against the square of the distance, `Shape.cpp`) | Decided without rounding on stored integers, edges included (SX-2) | Two triangles that share an edge leave nothing between them, so that no tolerance is needed; with steps from 0.001 a point off an edge by less is rare |
| V309 | A `focal` with a `size` of 0, which its JSON takes and its R function refuses, has no window at all: every cell is no data (lasR's code run in the reference image, `tests/golden/raster_filters`) | The window is the cell itself, and the result the raster (ST-21) | The cell in the middle always belongs to its window |
| V310 | `pit_fill` tells no data in its result by the value: what is below the lowest height of the chunk. A mean of equal heights can be a last bit below them, so that flat ground gets holes: 2 cells of 480 at 10.1 m with spikes at the default parameters, 13 with a `dil_radius` of 1, and 123 with thresholds of 0. A height made in part of the −99,999 of a cell without data stays when it is above the lowest: 3 cells of 1,600 in a raster at 2,000 m with one cell of 0 (lasR's code run in the reference image, `tests/golden/raster_filters`). And the lowest height is another in another chunk. A median that takes such a height gives another one: other heights, not only other cells without data, were seen where the relief is 2,500 m | A result is no data when a cell that it was made from has none (ST-22, OQ-265) | No holes in the ground, no heights made of no data, and the same cells however a run is cut |
| V311 | The buffer of `pit_fill` is the largest of `lap_size`, `med_size` and `dil_radius`, in cells, while a cavity is filled from up to 20 cells away: on the `bcts` tiles by file at 1 m with the default parameters 228 cells differ from the raster filtered whole; with a buffer of 60 m none does. A run of one chunk changes too, with a `dil_radius` of 2 or more, since cells without data around the raster count as many as the buffer has, and cells are treated apart at its end: of `MixedConifer.las`, `max` at 1 m, 500 cells differ between lasR's own buffer and one of 60 m at a `dil_radius` of 2 and 1,025 at 4 (5,124 and 5,384 of 8,072 cells lost with its own, 4,761 and 4,534 with 60 m), and none at 0 and 1 (all run in the reference image) | The sum of what the steps reach, 23 cells for the defaults (ST-22, EN-15) | A run in chunks gives the raster of one chunk, and the result does not depend on the buffer: it is that of lasR with a large one |
| V312 | `chm_prep` reads memory that is not its own, or was never written. An even `lap_size` or `med_size` of 4 or more: the cells beyond the end of the row, and beyond the raster, for the last cells whose window is taken to fit. A `med_size` of 0: the 4 bytes before an allocation of none. One below 0: the median of memory that was not initialised. Nothing checks the sizes. Each was run with these sizes in the reference image, the first two under the address sanitizer of GCC | A window that leaves the raster is left out; both sizes are 1 or more, `dil_radius` 0 or more (ST-22, OQ-267) | Defect |
| V313 | A voxel is counted from the box of the points, with a plain `floor`: with sides of 0.1 m, of 400 points in steps of 0.05 m, two in each voxel, the pairs from 0.4 m on were put together otherwise (kept 8, 11, 13, 14, 16), which depends on the box. For the cells of `filter_grid` and `sampling_pixel`, a point on the outer east or south line of the box of the points falls in the cell before it: two points at x = −1.5 and −1.0 with cells of 1 m are in one cell, and in two when a third lies at −0.2 (all run in the reference image) | Whole multiples of the size, a point on a side or line always on the same side of it (FX-17) | A point is in the same voxel whatever else is read |
| V315 | Chunks do not agree near their edges. `sampling_voxel` at 5 m on `Topography.las` leaves 190 voxels with several points and 202 with none in chunks of 47 m, and one point in each of the 7,864 in one chunk; `classify_with_ivf` at 2 m finds 2,340 points isolated instead of 2,297, since its buffer is one voxel | One point in each voxel with one seed for the run (FX-18, OQ-270); a buffer of two voxels, and 2,297 points (FX-21) | A chunked run equals an unchunked one |
| V316 | The cells of `sort` have 50 times the metres of a unit as their side: 15.24 feet, not 164, for a CRS in feet; 50 degrees for a geographic one (run in the reference image) | 50 m in the unit of the CRS, 164.04 feet (FX-22; OQ-273 for a geographic one) | The factor goes the wrong way |
| V318 | The random amounts of V296 bend straight borders, and slivers fill the bends: a square grid of 1,000,000 points gave 1,999,697 triangles with them and 1,996,002 without (lasR's delaunator, run alone with noise of the same size) | No such triangles (AL-2) | They hold no place, and have sides as long as the border |
| V321 | A point on the side of a frozen triangle splits it when the triangle beyond, which is not frozen, is the one that was found: `delaunayInsertion` asks the found triangle alone. One half stays frozen, the other is open to points again (set `side` of `tests/golden/delaunay/frozen.txt`, computed by lasR's code in the reference image) | The point is refused (AL-7, OQ-279) | A frozen triangle is there at the end, and which triangle was found decides nothing |
| V322 | `classify_with_ptd` leaves out, in each pass, the points whose cell of 1 unit had no change in the pass before, also when the present pass has already changed it, so that the size of the cells is a part of the result: with cells of 5 units in place of 1, 5 of some 72,700 ground points differ (the first 300,000 points of a benchmark tile, `res` 20, lasR's code compiled with either size) | A point is left out only when nothing changed since it was looked at (AL-8) | The cells are there for speed |
| V323 | `spikefree` sorts by Z in single precision and `classify_with_ptd` by Z, both with `std::sort`, which leaves the order of equal heights open. The same points in another order in the file give another surface: 25 of 6,938 cells differ, by up to 12.6 m (the first 300,000 points of a benchmark tile, 1 m cells, `freeze_distance` 2, lasR's code compiled alone) | An order without ties (AL-7, AL-9, D308) | EN-40 |
| V324 | The outer square of the incremental triangulation has its corners 10⁸ units from the middle of the box of the points | At the ends of the numbers that can be stored (AL-6, OQ-280). Slivers along the hull are missing in both, but not the same ones | Every test is on whole numbers, and the box decides nothing |
| V325 | The heights of the cloth of `classify_with_csf` depend on how lasR was compiled: where the compiler fuses multiplications and additions, as GCC does by default on processors that can, their last bits differ in every one of the 7 cases of `tests/golden/csf/large.txt`. No class did there (lasR's code compiled by GCC 15 for x86-64-v3 with and without `-ffp-contract=off`; the second gives the results of the reference image) | Those of the reference image, without fusing (ST-18) | The same on every platform |
| V326 | A particle whose row and column hold no height makes `classify_with_csf` search among its neighbours, each from scratch over an area that grows with the square of the distance: with two points in opposite corners of a square, 0.15 s for one of 20 m, 2.5 s for 40 m and 24 s for 60 m at 0.5 m, before the first step (lasR's code, compiled for this) | The same heights from one pass over the cloth: 6 ms for 60 m, 1.4 s for 1 km (ST-18) | A chunk with a few points far apart does not hang |
| V327 | `classify_with_csf` reads memory that is not its own for a point at the end of a box whose width rounds down to a whole number of steps while the place of the point rounds up, such as from 0.1 to 0.1 + 2 steps of 0.1 (its weight is next to nothing), and for a `rigidness` below 0. The count of particles overflows for a `cloth_resolution` of 0 or a box of 10⁹ m (lasR's code run under the sanitizers of GCC) | The last particle is taken for the one beyond; the parameters and such a box are errors (ST-18) | Defect |
| V328 | `classify_with_csf` asks its filter again after it has set the points of `class` to 0: with ground as the filter and class 2, all 8,159 ground points of `Topography.las` end as 0 and none becomes ground, and with a filter of the classes 1 and 2 the ground goes to other points than those of the cloth, 16,046 in place of 17,545 (run in the reference image) | The filter is asked once, before any class changes (ST-18): 3,246 of the 8,159 are ground, as many as lasR finds when `class` is 7 | Defect |
| V329 | A raster of a triangulation counts the centre of a cell as inside a triangle when it lies up to 0.14 mm beside it (`TriangleXYZ::contains`: a squared distance of 2 × 10⁻⁸, in the unit of the coordinates), and takes the plane of whichever such triangle comes last. Of a canopy model of 0.5 m from the first returns of `Topography.las` 15 of 326,914 cells differ by more than 1 mm from the value in the triangle that holds the centre, by up to 66 mm, and one of them lies outside the hull; of a DTM of 1 m 1 of 81,653, by 2 mm (run in the reference image against `spikes/src/delaunay.rs`, each cell checked with exact numbers) | The triangle that holds the centre (ST-12) | No cell depends on the order of the triangles |
| V330 | `transform_with` a raster asks for no buffer, nor does `rasterize` with metrics that it computes point by point, such as `min` and `max`: near the edge of a chunk a value between centres is then made without the cells of the next. Of the points of the four `bcts` tiles by file from X 885100 to 885101.05, their heights above the lowest points of cells of 5 m, 255 of the 265 within half a cell of an edge between files differ from those with a buffer of 5, by up to 0.42 m; with that buffer they are those of one raster of all tiles (`normalize_raster_chunks`; run in the reference image) | The buffer covers the cells that are read (EN-15, ST-10) | A chunked run equals an unchunked one |
| V335 | `classify_with_ptd` never classifies its first seed, the westernmost: the lists of ground and outliers start one vertex too late (`get_ground_fid`, `get_spikes_fid`, read). Of 100 points on almost level ground, each a seed, 99 became ground, and the one left out was the westernmost, with `max_iter` 0 and 50 (run in the reference image) | It is classified like the others (ST-19); comparisons with lasR name the point | Defect |
| V336 | Without a triangulation, `transform_with` with `-` deletes every point of the chunk when fewer than three points are ground, though one or two have a height; when all ground points lie on one line it kept all 500 points of a test (run in the reference image) | With one ground point or more every point takes the value of the nearest, with the warning of ST-11; with none they are deleted as in lasR, with a warning that names the chunk and counts them (ST-13) | A few ground points are better than none, and no loss is silent |
| V337 | A strip or tile that is not in a raster file holds no-data when the file has a no-data value, and 0 when it has none (GDAL, through which `load_raster` reads: `sparse_without_no_data` of `tests/golden/geotiff_read`) | No-data in both (IO-59) | Nobody measured a 0 there: as heights, such cells would pull points to the ground at 0 |
| V338 | `load_raster` reads every format of GDAL, and takes the CRS, the place and the mask of a raster from files beside it too (`.aux.xml`, world files, `.msk`) | GeoTIFF files alone, by what is in them; only the CRS of a local file without GeoTIFF keys comes from its `.aux.xml` (D316). What is not read is refused by name (IO-59) | No native code; what decides the cells and their place is in one file |
| V339 | The cells of `spikefree`, those of the density and those whose highest points go in first, begin at the corner of the box of each chunk. With a `freeze_distance` of 0 the surface then depends on how the run is cut, however wide the buffer: in chunks of 100 m with a buffer of 40, 36,781 of 327,184 cells of 0.5 m of `Topography.las` are more than 1 mm from the whole, up to 13 m, and with one corner for all chunks 229 (the kernel of lasr-rs with either corner) | The kernel takes the box of the run from its caller (AL-9, D306, D325) | EN-40 |
| V340 | `spikefree` sorts the heights in single precision and then stops at the first that is above the one before in double precision: "Point are not inserted in Z order". `Topography.las`, whose Z has steps of 0.25 mm, raised by 5,000 m fails so (run in the reference image) | Heights are sorted as they are stored | Defect: a valid file is refused |
| V341 | A point on the side between two triangles, one of which is frozen or would freeze, is judged in `spikefree` by the triangle that the search finds first, which depends on how lasR numbers its triangles. Three or more points on one side of the box of a cloud lie so too: with ten on each side 85 of 200 generated clouds of 340 points have a cell that differs, 165 cells in all, and with one or two on each side none | By the triangle to the right of the point (AL-6), the same for every order | With V323 and points on one circle, all of the difference that was found: `docs/benchmarks.md`, P3b-3b |
| V342 | The no-data value of a raster file marks the cells that equal it as `f32` (`Raster.cpp`). A file whose text for the lowest `f32` is rounded, `-3.402823e+38`, as programs write it, gives heights of −3.4e38 | Where the value is close to the largest or lowest `f32`, the cells that GDAL's mask of no data marks (IO-59); else those that equal it | No cell of a terrain has such a height |
| V343 | `classify_with_ptd` fails with "Invalid grid dimensions." when the points, or their middle moved by half of `res`, lie on one line along an axis at a whole number of units: 60 points along X at Y = 0 and `res` 5, or at Y = 0.5 (lasR's code compiled alone) | They are classified | Defect |
| V344 | A point that lies on a side of a triangle is measured by lasR against whichever of the two triangles its list of the cell names first, which depends on all insertions before. The outcome shifts the numbers of the vertices, which seed the random planes, and so changes outliers elsewhere: against lasr-rs 1 vertex of 25,620 of `Topography.las` differs and 540 of 1,269 outliers; the same code of lasR built with GCC 15 instead of 13 changes 85 of 103 outliers of `MixedConifer.las` and 243 of 447 of `Megaplot.las`. Where the points lie at regular places the vertices differ too, 0.8 to 2.1 in 1,000 at steps of 10 cm and 58 to 93 on a grid of 1 m, and are as near to the true ground as lasR's (`docs/benchmarks.md`) | The triangle a little to the right of the point, and by far less above it. With places made 20 times finer, so that almost no point lies on a side, and lasR's cells of V322, both give the same classes on the first two clouds, but for V335 | What was inserted before should not decide it; to follow lasR its lists would have to be kept in its order (OQ-306) |
| V345 | With a `res` of more than twice the width of the points and their ring `classify_with_ptd` divides by 0, and the ring loses its points or gets places that are no numbers (`make_buffer`, read) | A ring of at least the four corners | Defect |
| V346 | The fixed lengths of `classify_with_ptd` are bare numbers. The ring of virtual points is 30 units of the coordinates away, 9 m for a CRS in feet and most of a continent for a geographic one (`buffer_size` of `LASRptd`, read), and a vertex is an outlier from 0.75 units of the heights on, 0.23 m in feet (`PTD::run`, read). It runs on geographic coordinates without a word, and reads `rotation` without using it | 30 m in the unit of the CRS (D253, D309); `buffer_size`, which lasR's builders never write, stays in the unit of the coordinates. 0.75 m in the unit of the heights (D342). Geographic coordinates are an error at plan time (D343). `rotation` changes nothing here either, with a warning (ST-19) | The numbers were chosen for metres, and in degrees every slope is almost upright |
| V349 | `classify_with_sor` reads `m` as a whole number: on the 113 points of `edges/tiles/west.las` with `k` 8, `m` 0.5 and 0.99 classify the 45 points of 0, and 1.5 the 17 of 1 (run in the reference image). Its builder takes a whole number too | `m` as given (FX-23, D291) | A number that is written is used; the pipelines of lasR's builders give the same |
| V350 | `classify_with_sor` with `k` as large as the number of points or larger classifies none, without a word: of 113 points `k` 112 finds 17, and 113 and 500 none (run in the reference image). The search returns nothing, and the mean of all is not a number | The mean over the neighbours there are (FX-23, D292) | A chunk of few points is not left out silently |
| V353 | GDAL takes the format of a raster from the extension of its name (`GDALdataset::create_file`): `.img`, `.asc` and many more, and an unknown one ends the run | GeoTIFF for `.tif` and `.tiff`, a VRT for `.vrt`; anything else is refused before the run (ST-8) | The other formats need GDAL |
| V354 | The files that a VRT lists appear under their names as the chunks are done, and the VRT at the end (`StageRaster::set_chunk`, `finalize`, read). A run that fails leaves new files beside an older VRT, or without one; one without any file ends with an error | All get their names together when the run ends; without any file no VRT is written (IO-58) | An older VRT never shows a part of a new run |
| V357 | A raster or a triangulation that was made before `transform_with` a matrix moved the points can be connected to after it, and is looked up with the new coordinates (`transformwith.cpp`; read, not run) | An error at plan time (ST-14, OQ-321) | The two have different coordinates |
| V358 | `transform_with` a matrix that `check` false lets pass can move a coordinate beyond the 32 bits in which it is stored: with every coordinate of `Example.las` doubled, all 30 points get the same Y, 10,852,516.352, for about 10,496,001, and nothing is said (`transform_matrix_unchecked`; run in the reference image) | An error of the run that names the coordinate, the scale and the offset (ST-14) | Silent loss of data |
| V359 | Behind `transform_with` a matrix `summarise` takes the area of the box around the four moved corners of the core region: a file of 1,022.7 square units has 2,030.6 of them once it is turned, and about half its density (`transformwith.cpp`, `summary.cpp`; read, and run in the reference image) | The area of the region itself: a turn changes nothing, a scale does as in lasR (D324) | Defect |
| V360 | `load_matrix` takes any last row and `transform_with` leaves it aside, so that a projective matrix moves points as if that row were `0 0 0 1`, without a word (`loadmatrix.cpp`, `StageMatrix::transform` in `Stage.cpp`; read) | An error at plan time (ST-14) | The points would lie elsewhere than the matrix says |
| V361 | The buffer of a run is the largest need of its stages, though a stage sees points near the end of the buffer that an earlier one chose without its neighbours (`Engine::need_buffer`, read) | The needs of stages that change points by their neighbours add up (EN-15, OQ-325) | A chunked run equals an unchunked one |
| V362 | A value that a stage cannot use passes: any `operator` of `filter_grid` but `min` is `max` (`mean` kept the 3,042 points of `max`), a `method` of `sampling_voxel` is ignored, a negative `n` of `classify_with_ivf` classifies nothing, a `class` of 300 becomes 255, and a `shuffle_size` of 3 × 10⁹ wraps below 0, the order of the cloud (all run in the reference image on `Topography.las`) | An error before the run; no `operator` is `max`, as in lasR | A mistyped value would give another result in silence |
| V363 | The buffer of a chunk that is a circle is that of any other, `res` for a stage on cells (`need_buffer`, read), so that the far corner of a cell that holds a point of the circle can lie beyond it | The diagonal of the cell (FX-17, D340); the cells of `rasterize` stay as in lasR (D143) | A point is judged by its whole cell |
| V365 | `remove_attribute(s)` and `keep_attributes` say nothing of a name that the points do not have: `i` in the first removes nothing, in the second drops `Intensity` (run in the reference image) | The same result, with a warning for each stage (ST-6, D341) | A mistyped or short name goes unnoticed, and what reads the attribute later reads 0 |
| V374 | `shuffle_size` of `sampling_voxel`, `sampling_pixel` and `sampling_poisson`, 10,000 when absent, shuffles pieces of so many points, so that points from the start of the file stay more often, and which stay depends on the chunk. It is also why lasR is quick there on one thread: on 45,243,335 points of a benchmark tile 9.9 s of CPU time for `sampling_poisson` at 2 m, 4.9 s for `sampling_voxel` at 2 m and 6.9 s for `sampling_pixel` at 0.5 m, and 41, 18 and 17 s with a shuffle of all | Any number above 0 is one random order of all points (FX-18, D271): 23, 11 and 10 s | The points kept do not depend on the chunk or on the order of the file |

A behaviour of lasR that looks like a defect and is not listed here is
reproduced, and raised as an open question, not silently changed.

## 13. Bindings later

Nothing in version 1 implements bindings, but two properties are kept so that
they stay cheap:

- **BN-1.** The engine can be driven entirely by a JSON string and returns a
  JSON string, with no global state other than the thread pool. A C function
  `lasr_execute(json)` is then a thin wrapper.
- **BN-2.** Columns are plain contiguous arrays with a scale and an offset, so
  they can be exposed without copying.

## 14. Open questions

| ID | Question | Needed by |
|---|---|---|
| OQ-1 | Name. `lasr` is taken on crates.io, and that crate installs a binary of the same name; `lasr-rs`, `lasr-core` and `lasr-io` were free on 2026-12-11. Nothing in version 1 requires publishing | Before any release |
| OQ-2 | Relationship with the lasR project: when to open the repository, shared issue tracker and test data | Before the first release |
| OQ-3 | Embed an EPSG table (code to WKT) so that `set_crs` with a code can feed COPC and LAS 1.4 writers. The `crs-definitions` crate (CC0) has about 6,000 horizontal definitions and no vertical ones. Answered on 2026-12-12 (D19): the table is embedded in phase 1 (DM-40, P1-1) | Answered |
| OQ-4 | FlatGeobuf: the `flatgeobuf` crate and its dependencies, or a writer of our own without spatial index | Phase 5 |
| OQ-5 | LAS 1.5 (approved in August 2025: a 393-byte header, formats 6 to 10 only, a new LAZ item version that `laz` supports): read it, and from when? Answered on 2026-12-12: refused in version 1 (D14) | Answered |
| OQ-6 | Defaults of the I/O scheduler (IO-6, IO-10, IO-12, IO-14). Phase 0 measured one host and one dataset (`docs/benchmarks.md`): IO-6 now proposes a ceiling of 64 and growth by half; the limits of IO-12 and IO-14 were never approached (peaks of 26 MB kept, computed from the hierarchy for chunks in row order, and 6 MB waiting, measured), and a model of a wider query needs about 100 MB kept (computed); nothing was learned about IO-10 or about halving after throttling, which never occurred. P1-5 builds IO-6 and IO-10 with these values as settings and tests the halving against the local server throttling; P2a-4 checks IO-12 on the recorded replay (QR-4); P2b-4b runs the remote benchmark at default settings on a second host that the owner names, and confirms or changes the defaults. D80 and D81 replaced the halving and the rule of IO-6 on a simulation and a local server, and leave to that run what the note for P2b-4b in the plan lists: how often and when real servers refuse, which decides the one in twenty, what they do to a client that lets some refusals pass, and whether the limit comes back after each fall | Phase 2b (P2b-4b) |
| OQ-7 | The split target of EN-12 and the constants of the memory estimates. lasR's best result on a 58-million-point query was about 36 chunks, for a pipeline without buffer | Phase 2 |
| OQ-8 | Triangulation: a port of lasR's patched delaunator and of its incremental code, or the `spade` crate for both. Measured in P3-0 (`docs/benchmarks.md`): the same triangles where they are unique, times within a factor of two of each other, 572 MB for the port and 1,450 for `spade` with 10 million points. `spade` keeps the diagonal that came first when four points lie on one circle, so that the order of the points and the cut of the run show in the result, and has no place for a rule; its interface (read, not tried) does not tell which regions an insertion changed, which `classify_with_ptd` needs to be fast, and frozen triangles, for `spikefree`, would have to be made of constrained edges; and it brings a crate under Zlib, which `deny.toml` does not list. Recommendation: the port, for both. Answered on 2026-12-24 (D259): the port | Answered; to be built by P3b-1 and P3b-2 |
| OQ-9 | Edge-strip cache so each plain file is decoded once per run (5.9): worth its complexity? Measured in P3-0 on the four benchmark tiles: with a buffer of 20 m the neighbours of a file decode 16 to 23 % of its points again, once the boxes of its LAZ chunks are known (IO-49), and the strips hold 7.5 to 8.3 %. A tile of 45 million points decodes at 32 million points per second with 8 threads, so a cache saves about 0.3 s of a tile whose ground alone takes many seconds to triangulate. Options: (a) no cache; (b) the cache, its memory in the budget and its strips kept until the last neighbour has run. Recommendation: (a), and to look again only if the benchmark of the phase 3 exit shows decoding above a quarter of the time. Answered on 2026-12-24: (b), in the form of D301, which replaces D260: runs by file share the units of neighbours within the bound of IO-50 | Answered |
| OQ-10 | Writing outputs directly to S3 | Phase 5 |
| OQ-11 | AWS web identity tokens (EKS with IAM roles for service accounts), role profiles and single sign-on | When a deployment needs it |
| OQ-12 | `write_vpc`: a WGS 84 footprint needs the inverse projection of the CRS. Bring a small projection engine for this one purpose, or wait for reprojection | With the CRS scope of version 2 |
| OQ-13 | Default for unreadable tiles (IO-17): fail, as specified, or warn and continue, as lasR does. Answered on 2026-12-12: fail unless `--allow-missing` is given (D15) | Answered |
| OQ-14 | EPT stored as `zstandard` or `binary`, and gzip hierarchies | When a dataset needs it |
| OQ-15 | Which chunks count in the `area` of `summarise`. lasR counts every chunk that was set up, emptied ones included (`summarise_metrics_empty_chunks`: the area of four tiles for 143 points in one), but not the chunks stopped by `stop_if` or flagged `noprocess` (`stop_if_outside`, `processing_noprocess`). Since v0.23 the rows of `summarise` metrics are those of the same chunks (D25). Options: (a) as lasR; (b) the chunks that hold core points; (c) every chunk of the plan. Recommendation: (a), the area of the regions processed, which reproduces lasR's result. Answered on 2026-12-24 (D192): (a) | Answered |
| OQ-16 | GUID and file source ID of a written LAS file. lasR writes 0 for both, whatever the source (`formats_write_las`). Options: (a) 0, as lasR; (b) the source's for a by-file chunk, 0 for merged and grid outputs. Answered on 2026-12-12 (D16): (b), with V49 | Answered |
| OQ-17 | Two WKT records. lasR keeps a source's `liblas` copy of the WKT record and writes its own WKT record beside it (`write_las_ept_whole`). Options: (a) as lasR; (b) drop the `liblas` copy always; (c) drop it when a WKT record is written. Answered on 2026-12-12 (D17): (c), with V50 | Answered |
| OQ-18 | Bit 4 of the global encoding of a LAS 1.2 file. lasR sets it whenever it writes a WKT record (`set_crs_epsg`), though LAS 1.2 reserves the bit. Options: (a) as lasR; (b) only in LAS 1.4 files. Answered on 2026-12-12 (D18): (b), with V51 | Answered |
| OQ-19 | What a CRS known only by a code (`set_crs` with a code, EPT `srs`, GeoTIFF keys) becomes in written files. lasR writes GDAL's WKT and no GeoTIFF key, and keeps the source's keys (V37); without a CRS database this engine cannot make that WKT (D4). Options for LAS files: (a) GeoTIFF keys holding the code for formats 0 to 5, and the error of DM-38 for formats 6 and more; (b) no CRS record and a warning. Sub-question, for (a) and for the rasters of IO-56: which GeoTIFF keys a code becomes, when nothing tells whether the CRS is projected or geographic (4326 and 6318 are geographic, 3857 and 4087 projected, and a compound code such as 7415 has no separate part codes): (i) key 3072, with a warning that a projected CRS is assumed, and key 2048 for a short list of geographic codes; (ii) no keys and a warning; (iii) bring OQ-3 forward to phase 2a: an embedded table of EPSG codes to WKT (`crs-definitions`, CC0, about 6,000 horizontal definitions, no vertical ones), whose WKT gives the kind of each code and which also lifts DM-38 for its codes. Answered on 2026-12-12 (D19): (iii), built in phase 1 (P1-1), whose packages need it: a code of the table gives its WKT and its kind (DM-40); in formats 6 to 10 it is written as a WKT record, in formats 0 to 5 as GeoTIFF keys of its kind (IO-26); a code outside the table is an error at plan time for `set_crs` (DM-37). Its cost: a dependency outside the earlier list of QR-12 and about 4.5 MB of binary | Answered |
| OQ-20 | The probe tile of an EPT source. lasR takes the first tile with points in the key order of each hierarchy page, which is lexicographic (`10-0-0-0` before `2-0-0-0`), visiting pages breadth first; IO-38 takes the lowest key by depth, then x, y, z. They differ when tiles disagree in schema, scale or CRS, which EPT forbids, and in what the probe tile supplies to outputs: the records lasR copies into written files (a `liblas` copy of the WKT record, OQ-17) and header fields such as the creation date. Options: (a) as lasR; (b) IO-38, with a deviation row. Recommendation: (b): the shallowest tile is the smallest. No corpus case shows it: the fixtures' tiles agree. Answered on 2026-12-21 (D21): (b), with V60 | Answered |
| OQ-21 | The `density` of the COPC writer when the key is absent: 128 in IO-64 (the experimental writer of `copc-stack`), 256 for lasR's default writer and `v0.23`. lasR's builder always writes the key, so only hand-written pipelines see the default. Options: (a) 256, as lasR's default writer; (b) 128, as the writer this engine ports (IO-63). Recommendation: (b), whose density has the meaning of that writer | Phase 5 |
| OQ-22 | Rasters written one file per chunk. (a) As DM-29 and DM-33 say now: each file has the cells of its own window, as in lasR; a point on a shared chunk edge counts in two files by grid, and by file it falls in the last row or column of its own file; the mosaic of the files differs from the merged raster on those rows and columns. `rasterize_tags` and `rasterize_per_chunk` equal lasR's files (0 cells differ). (b) Each file is a window of the one grid of the merged raster, in one of two variants. (b1) Each chunk places its own points (DM-23, DM-25) on the merged grid and writes the cells of its window: by grid the mosaic equals the merged raster, but by file at a buffer of 0 a point on the south or east edge of its tile falls south or east of its own window and is in no file. 38 cells of `rasterize_tags` differ from lasR's; on the `bcts` tiles by file at 5 m, a `count` would change 51 cells and leave 83 points in no file. (b2) Each file is a crop of the merged raster: no point is lost and the mosaic equals the merged raster, but a file then depends on its neighbouring chunks, which must be read or finished first. 99 cells of `rasterize_tags` differ from lasR's, and 102 cells of the `bcts` count by file. (c) As (a), but a file also has the cells of the closed box of its core region (DM-30), so that with a buffer no point on an edge is lost, where (a) puts such a point in a cell of the buffer (DM-33): a file grows by a row or a column where its south edge, or at negative coordinates its east edge, lies on a cell line (a row in three of the four `bcts` files at 1, 2 and 5 m), overlaps its neighbour there, and has another size than lasR's. At a buffer of 0 (a) loses nothing. Recommendation: (a). Answered on 2026-12-24 (D266): (a) | Answered; built |
| OQ-23 | Metric names and attributes whose name contains an underscore. lasR splits a metric name at its first underscore, so no such attribute can be used in a metric: every extra-byte attribute of `extrabytes/all_types.las` (`summarise_extrabytes_metrics` pins the error) and any other attribute or alias named that way. lasR also ignores the text that follows the number of a function: it reads `z_above820_5` as `z_above820` and `z_p99_junk` as `z_p99` (both run in the reference image). Options: (a) as lasR, which FX-10 states now; (b) split at the last underscore and refuse text after the number: every attribute can be used, and the names lasR accepts by ignoring their tail become errors. Recommendation: (b), with a deviation row and a corpus case for each side. P2a-2 built (b): V150, `summarise_extrabytes_metrics` and `summarise_metrics_name_tail`. Going back to (a) is a change of one function, `Metric::parse`. What (b) costs: a name such as `z_p99_max`, which lasR reads as `z_p99`, becomes the maximum of an attribute `z_p99`, which is 0 with the warning of DM-6 when there is none. Answered on 2026-12-22 (D123): (b) | Answered |
| OQ-24 | How server certificates are checked against the bundled roots plus `SSL_CERT_FILE` or `AWS_CA_BUNDLE` (IO-16). `ureq` takes extra roots only as a list that replaces the bundled ones, and the roots its `rustls` feature bundles (`webpki-roots`) are trust anchors that cannot be turned back into certificates. Options: (a) the `webpki-root-certs` crate, the same roots as certificates, passed together with the user's bundle: one more crate, CDLA-Permissive-2.0 like `webpki-roots`, no native code; (b) an own rustls configuration through `ureq`'s `unversioned` connector API: no new crate, but an API outside `ureq`'s semver promise, and the TLS transport must be rewritten; (c) change IO-16 to the trust store of the system (`ureq`'s `platform-verifier` feature): it binds system libraries on macOS and Windows (QR-11, D5), fails on Linux without a certificate store, and reads `AWS_CA_BUNDLE` nowhere. Answered on 2026-12-12 (D20): (a) | Answered |
| OQ-25 | The region of a circle query that crosses the catalog box. Since v0.23 (lasR issue 147) lasR keeps the centre and radius of such a circle: it reads the points of the disc, as DM-22 already asked, gives `summarise` the area of the whole disc although part of it lies outside the catalog box (`reader_circles`, `write_las_circle_edge`), and makes the merged raster cover the box of the whole circle, masked with it (`rasterize_circle_edge`). A circle whose disc holds the four corners of its box clipped to the catalog box becomes that box, a rectangle: the area of the box, no mask (`reader_circles_covering`, `rasterize_circle_covering`). Rectangles are still clipped to the catalog box. Options: (a) as lasR v0.23, which DM-19, DM-27, DM-31 and ST-3 now propose; V16 is no longer a deviation; the area of a circle centred on `Megaplot.las` jumps from the 53,133 m² of the box at a radius of 163.5 m to the 80,425 m² of the disc at 160 m; (b) draft 4: the core region is the disc intersected with the catalog box, for the area, the window and the grid, so that the density of a circle at the edge is that of the area that holds data and circles are clipped as rectangles are; V16 then stays a deviation for the area and the grid, and the five circle cases are tagged with it. Recommendation: (a): the points are the same, the area of the disc is lasR's deliberate choice (its test of issue 147 checks it), and the golden files then compare without exception. Answered on 2026-12-21 (D23): (a) | Answered |
| OQ-26 | The reader filter `head n`, new in lasR 0.23 (lasR issue 245): each chunk keeps the first n points that pass the other filters of the reader, in reading order, buffer points included; lasR ignores it on an EPT source and on stages other than the reader, and its builders refuse it on `write_las` only (FX-16, `reader_head*`). Options: (a) support it as FX-16 proposes, on every kind of source, and refuse it on another stage at plan time; `reader_head_ept` and `reader_head_on_stage` then differ from lasR and need a deviation row; (b) as (a), but ignore it with a warning on an EPT source and on another stage, as lasR ignores it; (c) refuse it in version 1 with a clear message. Recommendation: (a): it is cheap, since reading stops early, deterministic in the order of FX-16, and its two differences follow the rules of FX-5 and V9 for flags. Answered on 2026-12-21 (D24): (a), with V61 | Answered |
| OQ-27 | The `summarise` metrics of a chunk without core points. Draft 4 decided, as the owner asked, that such a chunk gives no value (V36), so that the arrays do not line up with the chunks. Since v0.23 (lasR issue 249) lasR gives every chunk whose area counts (OQ-15) one row, sorted by chunk: 0 for a metric whose function is `count`, `null` for the others, its NaN becoming `null` in its JSON (`summarise_metrics_empty_chunks`: four rows for one chunk with points; `summarise_metrics_buffer_only`; `summarise_metrics_emptied_chunk`, a chunk emptied by `delete_points`). Options: (a) as lasR v0.23, which ST-3 now proposes: V36 is no longer a deviation, the arrays line up with the chunks, and a chunk that fails under `--keep-going` gives the row of a chunk without core points (EN-44); (b) keep draft 4: no value for a chunk without core points, V36 recording the difference. Recommendation: (a), so the decision of draft 4 should be revisited: its reason, lasR's −9999 for a count, is gone, and arrays that line up with the chunks tell which chunk a value belongs to, which draft 4 could not. Answered on 2026-12-21 (D25): (a) | Answered |
| OQ-28 | Extra bytes that are not typed attributes, when a file is written: descriptors of type 0 and 11 to 30, and bytes that no descriptor covers. Until v0.23 lasR aborted when it wrote them; since v0.23 (lasR issue 320) it skips them when it reads and drops them, descriptors and bytes, from what it writes, with a warning for the deprecated types only (`extrabytes_all_types_write`: 122 bytes per record instead of 136; `extrabytes_datatype0_write` and `extrabytes_deprecated_write`: 24 instead of 28). Options: (a) as lasR v0.23: drop them, with a warning that names them; V43 is then no longer a deviation; (b) keep DM-3: write them back as opaque bytes with their descriptors, V43 recording the difference. Recommendation: (b): a copy that drops bytes of its source loses data without saying so, and LAS 1.4 gives a descriptor of type 0 the size of its bytes so that they can be carried without being understood. Answered on 2026-12-21 (D26): (b), with V43 | Answered |
| OQ-29 | A WKT record that holds nothing before its first NUL, beside GeoTIFF key records. lasR takes the empty record for the CRS, which then has neither code nor WKT: `summarise` reports `epsg` 0 and an empty WKT, its raster gets no keys, and `write_las` copies the empty record beside the key records (`crs_wkt_empty_and_geotiff`, whose keys give 26917). Options: (a) as lasR: such a record is a CRS without code or WKT, and the key records give nothing; (b) the record gives way to the key records, as DM-35 proposes and `lasr-core` does: the CRS of the keys, written as those records (IO-26), the empty record not written, since a writer rebuilds the projection records (IO-23); a deviation row then records lasR's behaviour. Recommendation: (b): the keys hold the CRS the file declares, and an empty record declares nothing Answered on 2026-12-21 (D30): (b), with V64 | Answered |
| OQ-30 | The GeoTIFF keys of a compound CRS read as a WKT whose root carries a code of the EPSG table and whose parts carry none. With D29 its parts have the codes of the table, so IO-56 writes its second form: keys 3072 and 4096 with those codes (28992 and 5709 for `crs_wkt2_compound_root_code`). lasR has GDAL write the keys, and GDAL, which finds no code on the parts, writes user-defined keys: 3072 and 4096 hold 32767 and 2048 the code of the geographic base (4289). Options: (a) IO-56 as written, with the codes of D29, and a deviation row; (b) the form of IO-56 for a CRS without part codes, the WKT in `<name>.tif.aux.xml` and no keys, as lasR's reading of the WKT gives none. Recommendation: (a): the keys then name the CRS the source declares, which a reader of the raster can use Answered on 2026-12-21 (D31): (a), with V65 | Answered |
| OQ-31 | Proxies that `ureq` 3.6 cannot use. Through an HTTP proxy it requests an `http` URL in a `CONNECT` tunnel to its port, 80 by default, never in absolute form (`GET http://host/path`); a proxy configured to allow `CONNECT` to port 443 only, as many are, refuses it, and the request fails as final (IO-16). SOCKS proxies need its feature `socks-proxy`, outside QR-12; lasr-rs refuses them with an error that names the variable. Options when a deployment needs either: (a) requests in absolute form for `http` URLs, which `ureq` 3.6 does not offer, so a transport of lasr-rs's own through the `unversioned` API; (b) the feature `socks-proxy`, a change of QR-12; (c) neither, and the user reaches `http` data through an `https` URL or without proxy. Recommendation: (c) until a deployment asks | When a deployment needs it |
| OQ-32 | Extra-bytes attributes whose name is taken. lasR adds every typed descriptor to its schema under its own name, and its accessors find the first attribute of a name (`PointSchema.cpp`): two descriptors of one name give both columns the values of the second, those of the first lost; one named as a canonical attribute writes its values into it (`Intensity` reads 7 everywhere); one named as a flag of the format loses its values to the flag (`Withheld`). Run in the reference image on files made from the fixtures (`crates/lasr-io/tests/las/defects.rs`). Options: (a) as lasR; (b) as built in P1-2: the first attribute of a name is read; a later one, one named as a canonical attribute or a flag of the format, and one without a name are carried as opaque bytes with their descriptor (DM-3), under the name `extrabytes_<k>` of the bytes no descriptor covers, with a warning that names them, so that a written file keeps them; (c) refuse the file. Recommendation: (b): no value is lost, and the warning says where it went. Answered on 2026-12-22 (D34): (b), and a name of DM-2 that the point format lacks is taken too, with V67 | Answered |
| OQ-33 | Scales that make no value. A header whose scale is 0: LASlib warns ("x scale factor is zero") and lasR reads every coordinate as the offset; an extra-bytes descriptor of type 1 to 10 whose option bit 3 gives a scale of 0: lasR reads every value as the offset. DM-13 and DM-14 divide by the scale, and `lasr-core` refuses one of 0. Options: (a) as lasR; (b) as built in P1-2: a scale of 0 or not finite, or an offset not finite, in the header is an error that names the field; in a descriptor, the attribute is carried as opaque bytes with its descriptor, with a warning. Recommendation: (b): the values of the file are not replaced by a constant. Answered on 2026-12-22 (D35): (b), with V68 | Answered |
| OQ-34 | A point record length shorter than the point format needs. LASlib warns ("point size 27 too small by 1 bytes for point type 1. assuming point_size of 28") and reads records of the size of the format: every point after the first is read from the wrong bytes, and a file of format 1 whose records are 20 bytes long fails after 71 of its 100 points ("end-of-file"), both run in the reference image. Options: (a) as lasR; (b) as built in P1-2: an error that names the length and the format. Recommendation: (b). Answered on 2026-12-22 (D36): neither: when the size of the point data is the count times the format's length, only the field is wrong (lasR then reads every point right) and the records are read at that length; otherwise an error. With V69 | Answered |
| OQ-35 | LAS versions other than 1.0 to 1.5. LASlib warns ("unknown version 1.6 (allowed 1.0-1.5)") and reads: a file marked 1.6 as LAS 1.5, so that a header of 375 bytes is refused ("header_size should at least be 393") and one of 393 read; a file marked 2.0 with a header of 227 bytes as LAS 1.0 to 1.2, all its points read. Options: (a) as LASlib; (b) as built in P1-2: refused as LAS 1.5 is (IO-22), with a message that names the version, and so is a major version other than 1. Recommendation: (b): no such version exists, and D14 refuses 1.5. Answered on 2026-12-22 (D37): (b), with V70 | Answered |
| OQ-36 | Extra-bytes attributes named as an alias of appendix A. D34 reserves the canonical names of DM-2, compared exactly, so an extra-bytes attribute may be named `z`, `intensity`, `class`, `Red`, `nir` or `x`, and is read under that name. lasR reads it too, but in conditions and metrics the alias wins: an extra byte `z` of 7 gives a `z_max` of 119.709, which is Z. Its `add_attribute` refuses such names as reserved words, and `flags` and `ScanAngleRank` break or hide in its callback (run in the reference image by the reviewer of P1-2). With DM-5, which accepts the aliases in conditions and metrics, such an attribute cannot be reached there; stage parameters, which take the exact name, reach it. Options: (a) reserve the aliases too, as D34 reserves the canonical names: the attribute is carried as opaque bytes under `extrabytes_<k>`, kept but unreadable; (b) as lasR: the attribute is read and reachable by its exact name in stage parameters only, an alias in a condition or a metric naming the canonical attribute, with one warning per run and attribute when a schema holds an attribute named as an alias; (c) as (a), but carried as a typed attribute under `extrabytes_<k>`, so that its values stay reachable under that name. Recommendation: (c): no alias becomes ambiguous, and the values stay readable; the warning of D34 says where they went. Answered on 2026-12-22 (D120): (c) | Answered |
| OQ-37 | The rule of the limit of IO-6, as first specified. P1-5 built it and found three flaws, in a simulation that drives the rules of the scheduler and the minimum rate of IO-8 (D33) with the defaults in virtual time (`crates/lasr-io/src/scheduler/sim.rs` of commit f2fe1ee, a fluid model, not a measurement, with the rules not chosen in `candidates.rs` there; its tables are printed by the ignored test `tables`), and on the scheduler itself at settings ten times faster: (1) on a steady server the bytes of an interval no longer grow once the limit stops, so one wave of throttling answers, which halves it once per answer, leaves it at 1 for the rest of the run (1,200 reads of a server answering in 20 ms: 120 s, against 1.9 s at a fixed 64; on the scheduler at scaled settings, 2.8 s, against 0.7 s with candidates D and E below); a server that throttles above 20 requests in flight leaves it at 1 too (263 s instead of 15 s at a fixed 24); (2) an interval without bytes is a baseline, so bursts of 40 reads 2 s apart ratchet it to 64 whatever the link; (3) a run completes on a steady slow link only while the bytes of an interval vary by less than the threshold: at 4 or 16 KiB/s varying by 10 % or 30 % from one second to the next, 34 to 40 of 40 reads of 200 KiB run out of retries, the limit climbing back to the ceiling within 30 s of each halving and the minimum rate cutting every body once a minute. Candidates, compared on 15 cases (fast links, a link limited in total, throttling, bursts, slow links steady and varying, a link that falls from fast to slow): (A) IO-6 as first specified: the limit grows by half at the end of each interval whose bytes grew by 10 % over those of the interval before, whether or not requests waited, and each throttling answer, timeout or lost connection halves it and holds it for 5 s; (B) a cap of the limit at the rate measured in an interval in which requests waited, over twice the minimum rate, and growth by probing: when requests waited, raise by half and keep the raise only if the bytes of the next interval rose by the threshold, else step back and pause five intervals, intervals without demand being no baseline; (C) the same cap, and growth by half each interval in which requests waited and nothing failed; (D) C with at most one halving per interval, since the answers of requests sent together tell one state of the server, as TCP takes one decrease per round trip; (E) B with the halving of D. B to E complete every read of every case; A fails 34 to 40 of 40 on the slow varying links. They are within 1.11 of the best fixed limit everywhere but after throttling, where D and E end sooner: 1.46 against a server throttling above 20, with 20 throttling answers in 3,000 requests, against 4.06 and 35 for B and C; after one wave, on a job of 2 s at best, 6 times the best for D and E and 7 times for B and C, the hold of 5 s costing most. E opens no more requests than bring bytes (27 on a link limited to 10 MB/s, where C and D open 64; 8 to 12 for bursts, where D opens 41), at up to 8 % more time where more requests would have helped. Options: (a) keep A and say what it does; (b) to (e) as above. Recommendation: (e), B with one halving per interval: every read completes, throttling is recovered from quickly, and no more connections are opened than bring bytes, which a ceiling that is a politeness limit (OQ-6) asks for; (d) if the owner prefers the simpler rule. What only a real second host can settle (P2b-4b, OQ-6): the margin of the cap (twice the minimum rate), the pause after a probe that brought nothing, the hold, whether one halving per interval is enough against a real server's throttling, whether a probe's gain is visible through real variation, and how S3 and others answer 64 connections Answered on 2026-12-22 (D40): (e); it was built and then replaced (D81), and what only a real second host can settle stays with P2b-4b under OQ-6 | Answered |
| OQ-38 | The rule of the limit of IO-6, again: rule E (D40), which the pull request that built it merges with (D49), falls to one request at a time in ordinary use. Its cap divides the bytes of an interval in which requests waited by twice the minimum rate, whatever kept them low, and its comparison (OQ-37) had no such case: it handed reads over at the start of an interval, read 10 KB or more at a time and had the headers within 0.3 s. Every read completes in all that follows, and no body was in danger in these three cases. (1) Many small reads: a few requests of 375 bytes, the header of a LAS file, bring few bytes, the limit falls, fewer requests bring fewer, down to 1 for as long as the reads are small. (2) A server whose headers take longer than an interval: an interval that receives nothing caps at 1. (3) A batch that starts with less than one header latency left in the interval: what is left brings nothing, and the limit falls to 1 at once. This is common, not special: with 0.28 s to headers it takes 7 of 20 hand-over phases, and it strikes in mid-run too (in 20 bursts of 200 tiles the limit fell from 41 or 62 to 1 several times). **Measured** on the real scheduler, with the product's defaults, against the local test server, which delays its headers, one run each, by the second review: 2,000 reads of 375 bytes, 0.28 s to headers: 549.6 s with E, 12.5 s with A (the rule first specified), 12.5 s with a prototype of F, 9.0 s at a fixed 64. 200 tiles of 250 KB, 1.5 s to headers: 246 s with E, 24.5 s with F, 6.5 s at a fixed 64. 200 tiles, 0.28 s: 4.0 s with E when handed over 0.1 s into an interval, 14.5 s when 0.85 s into it. 600 tiles, 1.5 s to headers: 71.0 s with F, 20.5 s with A, 15.5 s at a fixed 64. **Simulated**, not measured: the same small reads, 691 s with E, 14.5 s with A and F, 11 s at a fixed 64; 1,000 tiles, 1.5 s to headers, 1,588 s with E, 36 s with A, 39 s with F, 30 s at a fixed 64; 1,000 tiles handed over 0.1 s before the end of an interval, 25 s with E, 14 s with F, 11 s at a fixed 64 (`where_the_cap_misjudges` and the last cases of `tables`); the 7 of 20 phases, 200 tiles taking about 16.5 s instead of 5.2 to 5.7 s, and the bursts, in the reviewer's own model. There, without any cap, 3 to 37 reads fail in seven of nine slow links whose rate varies at random: a cap must stay, or something in its place. Candidates. (a) E as it is. (b) F: an interval caps only when the body of a request flowed through the whole of it; in the simulation it completes every read of the 15 cases of OQ-37 in the same time to 0.1 %, with 12 bodies cut instead of 8 of 40 on the links of 4 KiB/s. The client must tell when each body starts, a small change. It leaves three gaps: one slow body among small reads holds the limit at 3 or 4 while it lasts (simulated, a body at 5 KB/s); one stalled body takes it lower still, down to 1 (simulated), and the reads beside it wait (measured, 1,000 small reads: 46.8 s with F, 16.6 s with A, 5.1 s at a fixed 64); and headers slower than an interval, a fault of the probe that E shares, which judges a raise on an interval that the requests it started cannot have reached (measured, the 600 tiles above, the limit staying at 12 to 18; the simulated 39 s flatters F). (c) No cap in an interval that receives nothing: the smallest change, which cures cases 2 and 3 in the simulation, not the small reads. (d) G, proposed by the reviewer: an interval caps only when the bodies that flowed through the whole of it received on average less than their share, 2 KiB/s. In the simulation, the only place it was run, it closes the first gap of F, not the other two, and equals F on the slow links; it needs the bytes of each body. (e) A simpler rule without probing, to be drawn up. With (b), (c) or (d), the reviewer proposes to judge a raise only once requests started after it could have answered: with an interval of 5 s in place of 1 s, F takes 70 s instead of 351 s for 1,000 tiles at 3 s to headers, but 27 s instead of 14 s at 0.28 s (simulated), so that the wait should follow the latency. P1-5c compared them all, on the real scheduler against the local test server and in the simulation, with workloads drawn at random besides, in two rounds with an independent review between them (`docs/benchmarks.md`, P1-5c). (e) became rule H, which raises the limit on a proof that the last raise did no harm; the review found that its memory of a limit that failed makes it stick low when a server refuses now and then (1 % of refusals by chance: 660 to 1,343 s against 28 s at a fixed 64, measured), and it is left without it. Two rules remain, each tuned once: H-4w (H without its memory) and G'w (G judging a raise over a window that follows the time to the headers). What matters more than the choice between them is a change to the halving: every rule here halves on any single 503, and none comes down when a server answers 500 above a number of requests. In the variant * a failure halves the limit only when failures are more than one in twenty of the answers of the last three intervals, 500, 502 and 504 counting too: at 3 refusals in 1,000, 39 s with H-4w* and 42 s with G'w* instead of 95 to 225 s without (measured). Its price: up to three and a half times as many refusals from a server that limits requests a second (simulated); a gain that fades above 3 % of refusals; reads lost on a server that shuts out clients that ignore refusals (470 to 990 of 5,000, in the reviewer's model); and with `--allow-missing`, a run slowed by objects that always answer 500 (125 s against 35 s for 30 among 3,000 small reads, measured); and of 6,000 drawn workloads (simulated) H-4w* and G'w* lost reads that another rule kept in 18 and 14, against 109 to 167 without. H-4w* starts faster (600 tiles in 9.1 s against 11.7 s; 3,000 file headers of a catalog at 1.5 s in 82 s against 91 s); G'w* opens fewer connections (12 on average against 16) and cuts no body where small reads share a slow link with large ones (none against 16). The tables single out the variant, not the rule under it; the author recommended H-4w* by a small margin, and the reviewer, after repeating the measurements, about 65 % sure of it. What stays unknown: any real remote host. Answered on 2026-12-22: the variant * for the halving (D80) and H-4w for the rule (D81), built in the second stage of P1-5c (IO-6); building them raised OQ-100 | Answered |
| OQ-40 | A profile that holds static keys and also `sso_*`, `credential_process`, `login_session` or `role_arn`. Tools that copy the temporary keys of a single sign-on into the credentials file, for programs that do not know it, make such profiles. IO-20 says that a profile with these settings fails; the AWS command line uses a role and single sign-on before the keys, and the keys of the credentials file before `login_session` and `credential_process`, but keys of the config file after `credential_process`; GDAL 3.8.4, the version lasR uses in the reference image, uses the keys in every case, `role_arn` included (the reviewer of P1-6 ran both against a local server); GDAL 3.12.0 uses the keys before a role, and single sign-on and `credential_process` before the keys; the AWS SDK for Go uses the keys before all but a role taken with `source_profile` (from their sources). Options: (a) refused, whatever keys it holds; (b) complete static keys are used when the profile has no `role_arn`, the other settings being refused only without keys; (c) keys first, always. Answered on 2026-12-22 (D51): (b) | Answered |
| OQ-41 | An endpoint in the profile: `endpoint_url`, or a `services` section with an `endpoint_url` for `s3`, which AWS documents beside the variables and its command line reads. IO-21 does not name them, and GDAL ignores them. Ignored, the requests signed with the keys of another store would go to AWS. Options: (a) refused by name, with the variable to set instead; (b) read, after the variables, the entry for `s3` of the `services` section before the plain `endpoint_url`, with an error for a section that is named and missing, and the profile's own `ignore_configured_endpoint_urls`; (c) ignored, as GDAL. Answered on 2026-12-22 (D52): (b) | Answered |
| OQ-42 | How a bucket is named at a custom endpoint. IO-21 said both that `AWS_VIRTUAL_HOSTING` defaults to true as in GDAL and that a custom endpoint uses path-style addressing. The AWS command line names it in the path; the default that the AWS SDK for Go documents is the host, as GDAL's. Options: (a) as built: `AWS_S3_ENDPOINT`, the variable of GDAL, follows GDAL, the bucket in the host unless `AWS_VIRTUAL_HOSTING` is false; the endpoints of AWS's variables name it in the path unless it is true; (b) every custom endpoint names it in the path unless `AWS_VIRTUAL_HOSTING` is true, which breaks no store but differs from GDAL's default; (c) every one in the host, as GDAL. Answered on 2026-12-22 (D53): (a) | Answered |
| OQ-43 | A `.lax` file that cannot be used: damaged, cut short, or not fitting its file. lasR fails the run on a damaged one, hangs when its intervals pass the end of the points, and loses points silently when it is that of another file (V86). Options: (a) the index is not used, a warning names it and says why, and the file is decoded whole; (b) an error that names it, for every such index; (c) as lasR for a damaged one, an error, and (a) for one that does not fit. Recommendation: (a), as built: the index is only an accelerator, the result is right without it, and the user may not be able to write beside the data. Its cost is a run that is slower than the user expects, which the warning explains. Answered on 2026-12-22 (D55): (a) | Answered |
| OQ-44 | An index found wrong while points are read. An index made before its file was sorted, or for another file of the same number of points in the same box, passes every check made when it is opened; the first and last records of its intervals, read with the points, then lie outside their cells (IO-48). lasR does not look and loses points. When one chunk finds the index wrong, the chunks already finished through it may have lost points too, and may have written results. What the check sees, for 400 circles of 2 to 20 m on `Topography`, `Megaplot` and `MixedConifer`, measured by the reviewer of P1-10: a file sorted by X or by Z, reversed or shifted, all 400; reversed in groups of 50, all but 2, which were right; 2 % of the records swapped, 85, 39 and 59 errors against 279, 318 and 312 silent losses; two records swapped, 2, 7 and 26 silent losses. Nor does it see most damage to the number of a cell: 55, 102 and 90 single bits of the indexes of these files lose points in at least one of 144 regions, a 12 by 12 grid of the box, and finer regions show more (IO-48). Options: (a) the planner drops the index with the warning of V86 and starts the chunk again on the whole file; (b) the run fails with an error that names the file, its index and the record, and says to delete the index or to write it again; (c) as (a), and the check is made on every record read, each looked up in the tree; (d) as (a), and the index is dropped for the whole run, every chunk already finished through it being read again. Of (c), on the damaged indexes that pass every check of IO-48, it would see 61 of 133, 211 of 472 and 231 of 621 silent reads, about half or less; on edited files it was not measured. Recommendation: (d) where the finished chunks can be read again before their results are out, and (b) elsewhere, streaming mode included; (a) alone leaves results that may have lost points. The error can come late: with two cells of the index of `bcts_3` exchanged, 4 of 21 queries that met it did at their first read, and the others had given 1.57 million records before it (measured by the same reviewer). The reader as built returns an error and gives no point of the interval. Answered on 2026-12-24 (D191): (b) for every run, since what (d) can do depends on the results that are out, and so on the number of threads | Answered; built by P2a-3b |
| OQ-46 | Names of extra-bytes attributes longer than the 32 bytes of their field, which `add_extrabytes` accepts. lasR cuts them to 31 without a word (V90). (a) Cut, with a warning, and an error at plan time when two become the same. (b) An error at plan time. P1-4 built (a) and recommends it: the file is written, and the warning names what it holds. Answered on 2026-12-22 (D60): (a), and names that are the same without a cut are refused too | Answered |
| OQ-47 | More than 2³² − 1 points in a file of formats 0 to 5 without `version`, a merged file of a large catalog. IO-25 chooses LAS 1.2, which cannot count them. (a) An error when the point is written, after hours of work. (b) The plan is told the most points the file may receive, which the catalog gives, and chooses LAS 1.4 when they may be too many. P1-4 built (a), the only one it can decide alone, and recommends (b), in P2a-7. Answered on 2026-12-22 (D61): (b), in P2a-7, the error staying as the last guard | Answered |
| OQ-48 | A compound WKT whose horizontal part has a code and whose vertical part has none, written with `version` below 4. IO-25 writes keys when the horizontal code is known, and says nothing of the other part. (a) The horizontal key alone, with a warning. (b) A refusal that asks for `version` 4. P1-4 built (a), the text of IO-25, and recommends it: the user asked for the version, and is told. Answered on 2026-12-22 (D62): (a). The review ran lasR: it writes the whole WKT into the LAS 1.2 file | Answered |
| OQ-49 | Points with one or two of `R`, `G` and `B`. lasR looks at `R` alone (V92). (a) Any of them asks for a format with colours, the others written 0. (b) As lasR. P1-4 built (a) and recommends it. Answered on 2026-12-22 (D63): (a), with V92 | Answered |
| OQ-50 | The CRS of a VPC, which may be written in four forms. lasR reads `proj:wkt2`, else `proj:epsg`, and takes a WKT it cannot read for the CRS although a code stands beside it. `proj:code` (`"EPSG:3005"`) is the form that version 2 of the projection extension puts in the place of `proj:epsg`, and `proj:projjson` the one that holds PROJ's JSON; lasR reads neither, and the CRS is then empty. Options: (a) as built in P1-9: `proj:wkt2` first, a warning when `proj:epsg` contradicts it or when it cannot be read; the other two are not read, a warning says so, and the CRS is that of the file once opened; (b) as (a), and `proj:code` is read as `proj:epsg` when its authority is EPSG; (c) as (b), and `proj:projjson` gives the EPSG code of its `id`, else a CRS that no form of `lasr-core` can hold yet; and for a WKT that cannot be read beside a code of the EPSG table: (d) the code is the CRS, with the warning. Recommendation: (b): the code is as sure as `proj:epsg`, while (c) needs a CRS form of its own and (d) replaces what was declared, against DM-35 Answered on 2026-12-22 (D70): (b), built. (d) was not put to the owner and stays open: as built the WKT stands, with a warning, as DM-35 has it for the records of a file; the author and the reviewer would keep that | When such a VPC is met |
| OQ-51 | A source with points whose bounds, in the header of a file or in the `proj:bbox` of a VPC, are not finite or are inside out. lasR reads 0 points of such a file and warns, or all of them with an area of 0, and leaves such a feature out silently (V104). Options: (a) as built in P1-9: an error before any point is read; (b) as lasR; (c) the bounds are computed from the points when the catalog is built, with a warning, at the cost of reading the file once more. Recommendation: (a), and (c) if such files are met. Answered on 2026-12-22 (D71): (a) | Answered |
| OQ-52 | A feature of a VPC whose `pc:count` is 0. IO-44 leaves a source of zero points out, "as in lasR", but lasR does so for files only (V100). A count of 0 in a VPC is a claim of its writer, which may be stale or stand for "unknown". Options: (a) as built in P1-9: left out with a warning; (b) as lasR: kept; (c) its file is opened when the catalog is built, as when `pc:count` is absent, and left out only when the header counts 0 too. Recommendation: (c): it costs one header for a rare case, and no point is lost to a wrong count Answered on 2026-12-22 (D72): (c) | Answered |
| OQ-53 | The box of a source whose VPC declares another than the header of its file, known once the file is opened (IO-47). The box decides the chunks, the box of the catalog, the area, which sources a query or a buffer reads. lasR uses the VPC's and never compares (V107). Options: (a) as built in P1-9: the VPC's stands, with a warning; (b) the header's replaces it, with the warning: the chunks of a run then depend on whether the files were opened before planning, unless the planner always opens them, which a VPC is there to avoid; (c) the VPC's stands for a run whose chunks are planned, and the planner opens the files first when the CRS declared is geographic, where the rounding of lasR's writer matters, and uses the header's. Recommendation: (a), and (c) if VPC files in degrees are met: chunks are planned from the declared box, and DM-24 keeps the points outside it. Answered on 2026-12-24 (D190): (a) | Answered |
| OQ-54 | The `href` of a VPC as a URI. STAC says that an `href` is a URI, so that a space is `%20` and an absolute path may be a `file://` URL; lasR writes and reads plain paths, and leaves out silently the tile of either URI form (V105). Options: (a) as built in P1-9: plain paths and the locations of IO-2; a percent-encoded name is a file that is not found, an error that names the file, and a `file://` URL is refused, an error that names the VPC, the number of the feature and the scheme, not the `href`; (b) a local `href` that is not found as written is looked for again with its percent-encoding decoded, and `file://` followed by an absolute path is that path. Recommendation: (a) until such a VPC is met: nothing is lost silently. Beside a VPC read over HTTP an `href` must become a URL, and the question is another: whether it is a name or a URL reference. lasR and PDAL's `wrench` write names as they are (`FileCollection.cpp`; `vpc.cpp` of `wrench`, read on 2026-12-22, which also joins them to the URL of the VPC as they are, so that `tile#1.las` asks for `tile`); STAC services write URLs. Options: (c) as built: a URL reference, in which what no URL can hold and `#`, a fragment meaning nothing for a point file, are encoded; only a name that holds `?`, or `%` followed by two hexadecimal digits, is read as something else than itself, and gives a file not found; (d) a name, everything encoded: a relative `href` with a query string of its own, as a signed one, no longer works; (e) a URL reference as it stands: `#` cuts the name, and another file can be read for the one listed. Recommendation: (c). Answered for a VPC read over HTTP on 2026-12-22 (D107): (c). Answered for one on disk or on S3 on 2026-12-23 (D188): (a), as built, until a VPC with such names is met | Answered |
| OQ-55 | How a fuzz run starts from the inputs that the last run found. The nightly workflow ran only when started by hand, until 2026-12-24. Its job uploads what it found as artifacts, about 5 to 7 MB a target, kept 30 days, but an artifact of another run can only be downloaded with the permission `actions: read`, and the workflow has `contents: read` alone. Options: (a) give the job `fuzz` that permission, to read and not to write, and let it download the corpus of the last run on `main` and make it smaller (`cargo fuzz cmin`): about a minute more per target and run, nothing between runs, and a run more than 30 days after the last one starts from the seeds; (b) a cache of GitHub: no permission, no cost, but it is dropped after 7 days without use, the default, so that a run started by hand would often find none; the settings of the repository can lengthen that, for a private one with a payment method or a paid plan up to 365 days, and it shares 10 GB with the other caches, which push it out when they are full; (c) that cache and a weekly schedule: about 7 minutes of runner time per target at 300 s, 21 a week for the three targets and more with each target added; (d) the smaller corpora committed to the repository by hand: no permission and no runner time, some megabytes that grow the repository each time. Answered on 2026-12-22: (a). The job `fuzz` alone has the permission, and a run that passes leaves its corpus, made smaller, for the next one; only a run of the nightly workflow on `main` is started from (`fuzz/targets.py`) | Answered |
| OQ-56 | The length up to which a WKT is parsed. D75 first set 65,535 bytes, what an ordinary record holds, before it was known that lasR, through GDAL, reads up to 100,000 bytes and keeps a longer WKT without its codes, as D75 does. Options: (a) 65,535 bytes; (b) 100,000 bytes: the codes are those of lasR at every length, and a hostile WKT costs about 6 MB instead of 4. No real WKT is known to lie between the two. Answered on 2026-12-22 (D75): (b) | Answered |
| OQ-59 | A COPC file whose hierarchy is damaged. (a) An error that names the byte, as built. (b) As lasR (V115), and as decided for a damaged LAX index: a warning, and the file is read as a LAZ file through its chunk table, every point tested; only a depth limit is an error. The answer is then right, and a remote query costs the whole file. (c) As (b) for local files, an error for remote ones. A fault found only when a node is decoded (V116) comes too late for (b) unless the chunk is read again. Recommendation: (c). Answered on 2026-12-22 (D84): (c) | Answered |
| OQ-60 | How much of a COPC hierarchy a query checks. That a node is missing from a page shows only when every page is loaded and the counts are added up (IO-34). As first built, a query loaded the pages it needed, and its answer was then short without a word, though the page that lacks the node was loaded and the points lie in its region: with each of the 149 nodes of the file of five depths left out in turn, 148 queries of the box of its points were short; lasR gives them all, PDAL does not. (a) As first built, as EN-14 and IO-33 asked. (b) Every page for local files, before the first query is answered, and the pages needed for remote ones. (c) Every page always, as lasR, for remote files too: 32 bytes a node and a request for each depth of pages at least, 32 MB for a million nodes. Listing the 149 nodes of a local file took 43 microseconds, and a million half a second (one run in the review). Recommendation: (b), which closes the gap where it costs nothing to speak of. Answered on 2026-12-22 (D83): (c) | Answered |
| OQ-62 | A tile of an EPT dataset whose points do not have the attributes of the probe tile (IO-40, V125). EPT forbids it. Options: (a) refuse the tile, as built; (b) convert it as DM-9 converts another source of a chunk, attributes it lacks reading as 0, with one warning per attribute and run, once P2a-3 builds that conversion. Recommendation: (a) Answered on 2026-12-22 (D90): (a), built | Answered |
| OQ-63 | A hierarchy page of which a member has no meaning, or that gives a key twice (IO-39, V123). Options: (a) the whole page cannot be read: an error, or left out and listed with `--allow-missing`, as built; (b) pass over the member with a warning, as lasR does without one. Recommendation: (a): a member passed over is a hole of unknown size Answered on 2026-12-22 (D91): (a), built, for a page that lists a node not below its own or leaves its own out too | Answered |
| OQ-64 | The half step of the scale by which a region is grown before the cubes of EPT nodes are tested (IO-40). No dataset at hand has a point outside its cube: neither fixture, nor 77 tiles of `AZ_BrawleyRillito_TL_2018` (1,357,952 points); it follows from how a writer may round, and costs a tile now and then. Options: (a) keep it, as built; (b) the closed test alone, as lasR. Recommendation: (a) Answered on 2026-12-22 (D92): (a), built | Answered |
| OQ-65 | `AWS_EC2_METADATA_SERVICE_ENDPOINT` set, and nothing at that address gives a token. As built in part 1 of P1-6 there was then no metadata service, as without the variable, and requests are not signed. Options: (a) the same: the variable only says where a service would be; the implementer of P1-6 recommends it; (b) an error under D50: somebody set the source up, so it must work; the reviewer recommends it, having run the AWS command line with the variable naming a local server that answers 404, then a port where nothing listens: it moves on, but ends with "Unable to locate credentials" and sends no request to S3. With (b), `AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE` alone would not count as setting the source up, and the error would name `AWS_NO_SIGN_REQUEST=YES` and `AWS_EC2_METADATA_DISABLED=true` as the ways out. Answered on 2026-12-22 (D96): (b) | Answered |
| OQ-66 | The S3 server of the interoperability job. The plan names MinIO, which publishes no image any more: its repository is archived since 2026, its community edition is source only since October 2025, and `minio/minio` is gone from Docker Hub and refused by Quay (looked up on 2026-12-22). Options: (a) `pgsty/silo`, a maintained fork of MinIO (AGPL-3.0, release of 2026-12-15), pinned by digest; (b) `bitnamilegacy/minio`, the MinIO of phase 0, frozen since 2025-08-19; (c) `versity/versitygw`, an S3 gateway over a directory (Apache-2.0, release of 2026-12-07); (d) `rustfs/rustfs` (Apache-2.0, release of 2026-12-18); (e) MinIO built from its archived source in each run. `adobe/s3mock` is out: it does not check signatures of presigned URLs and has no host-style addresses. Answered on 2026-12-22 (D97): (a) | Answered |
| OQ-67 | A region that is given and is not the bucket's. IO-21 gives the order in which a region is chosen and does not say what follows when S3 refuses the request for it, as for somebody with `AWS_DEFAULT_REGION` set who reads a bucket elsewhere. Options: (a) an error that names the region of the bucket; (b) at S3 itself, never at a custom endpoint, the region that the bucket reports is used for it, with one warning, as GDAL, and so lasR, follows S3's answer (V81). Answered on 2026-12-22 (D98): (b) | Answered |
| OQ-69 | The exit status of `lasr info` when a source cannot be read. CL-1 gives 2 to an invalid command line and to "every refusal at plan time (EN-10)", which for `lasr run` includes everything found while the catalog is built, a missing or damaged file among them; `lasr info` builds a catalog and has no plan. Options: (a) as built in P1-11: 2 when the words of the command line are refused before any source is looked at (an unknown command or option, no source, a location that cannot be parsed), 1 when a source is missing, damaged or of an unknown kind, or the inputs make no catalog; a script can tell its own mistake from a bad file, but the same missing file gives 1 from `info` and 2 from `run`; (b) the letter of CL-1 for both: 2 for all of these, and 1 only when the result cannot be written; the two commands agree, and 2 says little. The implementer and the reviewer of P1-11 recommended (a). Answered by the owner on 2026-12-22: (a), as D101 | Answered |
| OQ-70 | The stream of the text of `lasr info` and of `lasr version`. CL-2 says that nothing but the result JSON goes to standard output; CL-4 names standard output for `--json` only, and CL-3 says "prints". Options: (a) as built in P1-11: what a command is asked for goes to standard output, whatever its form, so that `lasr info tiles \| less` and `lasr version > file` work as they do for other programs; warnings and errors go to standard error; (b) the letter of CL-2: the text goes to standard error, and only JSON is ever on standard output, which protects a script that forgot `--json` from parsing text, and gives it nothing. CL-2 was written for `lasr run`, whose `info` stages print to standard error (V23) in both options. The implementer and the reviewer of P1-11 recommended (a). Answered by the owner on 2026-12-22: (a), as D102 | Answered |
| OQ-71 | `lasr info` on a file whose extended records cannot be listed: the header counts records that the file does not hold. A run reads its points when an ordinary record gives the CRS; otherwise building the catalog lists the extended records too (IO-33), and a run fails as `info` does. CL-4 prints the records. Options: (a) as built in P1-11: an error that names the file, exit status 1, and nothing is printed, as for any source that cannot be read (IO-44); the person who runs `info` to learn what is wrong gets the message and not the header; (b) the source is printed with the records that could be listed, with a warning; a script that reads the JSON cannot tell that the list is short unless a member says so. The implementer and the reviewer of P1-11 recommended (a), since a list that is silently short is worse than none. Answered by the owner on 2026-12-22: (a), as D103 | Answered |
| OQ-72 | Whether the bytes of the headers of remote files are kept for the run. IO-11 keeps all metadata, without limit, so that a header read again costs no request; but the first request of a file brings 64 KiB, of which the header and its records take a few hundred bytes to a few kilobytes: 655 MB for a catalog of 10,000 files. Options: (a) as built in P1-9: the catalog lets them go once it has what it needs of a file, and the file costs one request more when its points are read; (b) as IO-11 says, kept: no request more, 64 KiB for each file until the end of the run, which the memory budget (EN-22) must know; (c) the parsed header, a few kilobytes, stays with the source of the catalog and is handed to the reader of its points, so that neither the bytes nor the request are needed: a change of `LasFile` for the engine to make. Recommendation: (a) now, and (c) with the planner (P2a-3, P2a-4), which owns what a run keeps. Answered on 2026-12-22 (D74): (a), then (c) | Answered |
| OQ-73 | The base of the hrefs of a remote `.vpc` whose URL answers with a redirect. RFC 3986 (5.1.3) takes the URL that answered last; IO-41 takes "the location of the `.vpc` file", which is the one the user gave. They differ when a short or permanent URL leads to a storage URL. Options: (a) as built in P1-9: the location given: its host sees every request, may redirect each as it did the first, and its query string, a signature or a token, goes on to its files and to no other host; (b) the URL that answered last, as RFC 3986 and browsers do: right when only the `.vpc` is redirected and its files lie beside the target, but the query string of a presigned target signs one object and is wrong for its files. Recommendation: (a), which IO-41 states for `ept.json` too; one rule for both; and (b) is a wrong guess whenever the target is presigned. A VPC with full URLs works with either. Answered on 2026-12-22 (D105): (a) | Answered |
| OQ-74 | An `s3://` href in a VPC written by someone else. It would be requested with the user's own credentials from a bucket that the writer of the VPC chose; the secret key is not sent, but the owner of the bucket could learn who asked. Options: (a) followed always; (b) followed only when the VPC is local or itself on S3; (c) followed only when an option asks for it. Answered on 2026-12-22 (D106): (b) | Answered |
| OQ-75 | Values and forms of a pipeline that lasR passes over, changes or uses although they mean nothing. **What a builder of lasR writes**, with what lasR then does (V143): `ncores` 0, which is every thread available, with the results of any other number; an `ncores` under 0, which fails ("libgomp: Out of memory") when threads are started with it, and otherwise runs (`concurrent-points` with `summarise` alone, `sequential`, the second number of `nested`); `add_extrabytes` with a `scale` of 0, an attribute that reads 0 or `null` whatever is set, or with an empty name; `stop_if_outside` with a box inside out, which stops nearly every chunk; `write_las("")`, a file named `.txt`; a `buffer` under 0, which loses points when the pipeline streams; bins of width 0 or less; a `default_value` beyond 32 bits, infinity; a radius of 0 or less and a rectangle inside out, 0 points. A `res` of 0 or less and an empty `method` fail in lasR too. Options: (a) as built: `ncores` 0 is read as lasR reads it, the others are errors that name the stage and the key; (b) all are errors; (c) all as lasR. Recommendation: (a): 0 threads has a use and gives right results; each of the others loses points or writes what nobody asked for, without a word. **What only a document written by hand holds** (V140): text after it, fractions, numbers beyond their type and booleans for integers, entries of `filter` that are no string, an unknown `strategy` or `data_type`, a `chunk` under 0, `keep_attributes` with `names`, several of `name`, `names` and `keep`, a negative `epsg` beside a WKT. Options: (a) as built, an error for each; (b) as lasR; (c) lasR's reading with a warning. Recommendation: (a): the document says something else than lasR does, and the correction is a word. Answered on 2026-12-22 (D116): (a) for both kinds | Answered |
| OQ-76 | A reader whose lists of queries are empty, which `reader_circles` writes when a selection of plots comes out empty. lasR then reads the whole catalog (V141). Options: (a) as built in P2a-1: an error, with one for lists of different lengths, a radius that is not above 0 and a rectangle that is inside out; (b) as lasR, the whole catalog, with a warning; (c) no chunk at all, and an empty result, with a warning. Recommendation: (a): the pipeline asked for queries, (b) can process and write terabytes by mistake, and (c) looks like a success; a program that expects empty selections can test for them. Answered on 2026-12-22 (D113): (a) for lists that are empty or differ in length; the radius and the rectangle are asked in OQ-75 | Answered |
| OQ-77 | `set_crs` that gives neither a code nor a WKT (`epsg` 0, a negative code, an empty `wkt`). lasR removes the CRS (V142); DM-37 does not say. Options: (a) as built in P2a-1: an error; (b) as lasR: the outputs have no CRS, with a warning; (c) an error, and a form that says it on purpose, if somebody needs to remove a wrong CRS. Recommendation: (a), and (c) when asked: setting the right CRS is what `set_crs` is for. Answered on 2026-12-22 (D114): (a) | Answered |
| OQ-78 | A metric given twice to `summarise`. lasR gives `null` for it (V145). Options: (a) as the type of the result built in P2a-1 has it: one array for each name, with the values of the metric, the second mention changing nothing; (b) an error that names the metric; (c) as lasR. Recommendation: (a): the result is an object, whose keys are the names, and the second mention asks for nothing else. `rasterize` is not concerned: it makes a band for each mention, as lasR. Answered on 2026-12-22 (D115): (a) | Answered |
| OQ-79 | A `filter` or an `output` on a stage that uses neither, such as a condition on `add_rgb` or `set_crs`. lasR ignores the filter without a word, and lists an output that is never written in its result (V144). Options: (a) as built in P2a-1: a warning, and the key is ignored; (b) an error, as for reader flags on another stage (V9) and `head n` (V61). Recommendation: (a): lasR's constructors for these stages take no filter, so only a document written by hand has one, and EN-8 makes an unknown key a warning too; (b) if a condition that is not applied is held to be worse than a run that stops. Answered on 2026-12-22 (D112): (b) for a `filter`, (a) for an `output` | Answered |
| OQ-80 | Texts of filters that lasR accepts by passing over a part of them (V151): what follows a number (`Z > 205 & Z < 210`, `Z < 210 < 215`, `Z > 205m`, `-keep_class 2.7`), an argument that a flag does not take (`-keep_first 7`), a condition without attribute (`> 5`), the value `nan`, a second `head n` or `-depth`. Options: (a) as built in P2a-2, provisionally: an error that names the text, so that a pipeline whose filter lasR half reads stops; (b) as lasR: the pipeline runs and gives lasR's points, those of a filter that nobody wrote; (c) as lasR, with a warning that says what was ignored. Recommendation: (a): the second half of two conditions joined by `&` is lost otherwise. It costs nothing to pipelines whose filters come from lasR's helper functions, which write none of these. Answered on 2026-12-22 (D124): (a), an operator in the attribute included | Answered |
| OQ-81 | Values that are not numbers, which an extra-bytes attribute stored as a float or `gpstime` may hold. In lasR a condition drops the points for which the opposite comparison is true, so that `Height > 2` keeps the points without a number, and so do all operators but `==` and `%in%` (run in the reference image). Options for conditions: (a) as built in P2a-2, as lasR: only `==` and `%in%` drop these points; (b) a comparison with such a value is false, as in mathematics: only `!=` and `%out%` keep the point; the points kept then differ from lasR's when such values exist, and a deviation row says so. For metrics, which lasR leaves to chance where it sorts (V156), built: `max`, `min`, `mode` and `aboveNN` pass over them, the others give no number. Recommendation: (b) for conditions, since a point without height is not above 2, and the metrics as built. (a) is built, not (b), because section 12 has a behaviour of lasR reproduced until the owner says otherwise. Answered on 2026-12-22 (D121): no comparison is true for such a value, so that, unlike in (b), `!=` and `%out%` drop the point too | Answered |
| OQ-82 | The record number that `-keep_every_nth` tests in an octree source (FX-8). In a LAS or LAZ file it is the place of the record in the file. An EPT dataset is a set of files whose order is given nowhere, and lasR ignores the flag there; in a COPC file the number of the first record of a node is known only once every node before it in the file is counted, which a query need not read. Options: (a) counted within the read unit, a tile or a node: no request more, the points kept are the same for every query, and the last points of each unit, fewer than N, are never kept; (b) counted over the dataset in key order, as FX-16 orders the units: a query then reads the whole hierarchy first; (c) for COPC by the place in the file, as FX-8 says, from the chunk table, and (a) for EPT. Recommendation: (a) for both, so that the two formats agree. Nothing is built: `ReaderFilter::evaluate` takes the number of the first record of a batch. Answered on 2026-12-22 (D122): (a) | Answered |
| OQ-83 | Attributes with generated names in several sources (DM-9). `extrabytes_<k>` names the place of the attribute in the records of one file (D34, D120). Two files that both have an extra-bytes attribute `z`, at other places, give it other names; two that have different attributes at the same place give both one name, and a chunk or a merged file would mix their values. Options: (a) by the name in the schema, as DM-9 says of every attribute: the first are dropped with a warning, the second mixed; (b) by the name in the file (`Attribute::name_in_file`, or that of the descriptor), under the name that the first source gives; attributes without name, and bytes that no descriptor covers, by their place. Recommendation: (b): files of one layout, the usual case, give the same either way, and no values are mixed. Answered on 2026-12-22 (D125): (b) | Answered |
| OQ-84 | The bounds of `-keep_scan_angle` in formats 6 to 10. LASlib computes an angle as `0.006f × n` in 32 bits and compares it with the bound in 32 bits; for about one angle in ten the two differ although the decimal numbers are equal, and a point at a bound can then be lost (`flag_keep_scan_angle_bound`: the five points at 0.738 degree of `-keep_scan_angle -20 0.738`). Options: (a) as built in P2a-2, as lasR; (b) the angle computed in 64 bits and rounded once to 32: the points at a bound are kept, and these differ from lasR's. Recommendation: (a): the angles are 0.006 degree apart, and a condition on `ScanAngle` compares in 64 bits. Answered on 2026-12-22 (D126): (a) | Answered |
| OQ-85 | Bit 4 of the global encoding in a file of formats 6 to 8 without a CRS. D18 sets it only with a WKT record, so such a file has it 0. LAS 1.4 R15, "Coordinate Reference System Representation", calls formats 6 to 10 with the bit unset an error (read by the review). Run in the reference image on `formats_pdrf6.las` of `tests/golden/written`: lasR and `las2las` (also from LAS 1.2 to format 6) leave it 0; PDAL's writer sets it. PDAL reads a file with the bit 0 and warns, "Global encoding WKT flag not set for point format 6 - 10"; with the bit 1 it does not warn; `lasinfo` and lasR read both without a word. Options: (a) as D18: 0 without a WKT record. (b) 1 in every file of formats 6 to 8, whether or not it holds a CRS, D18 as it is for formats 0 to 5. Recommendation: (b): it is what the standard asks, no program of the image minds it, and PDAL's warning goes; the bit then says in which form a CRS would be. The golden headers of lasR would differ in that bit, a new deviation. Answered on 2026-12-22 (D65): (b), with V95 | Answered |
| OQ-86 | The slots of an extra-bytes descriptor that are not used: the second and third scale and offset, and the first when its option bit is clear. LAS 1.4 R15 says 0 (read by the review); IO-23 writes 1 for scales and 0 for offsets, as lasR. Run in the reference image: lasR writes 1, whatever the source has; `las2las` writes 1 for an attribute that it adds and keeps the slots of a source as they are, zeros included; PDAL writes 0 in every slot. All read a file of either form alike: `lasinfo` without a warning, PDAL with the same values, lasR with the same bytes. Options: (a) 1, as lasR and LAStools. (b) 0, as the standard and PDAL. Recommendation: (a): nothing reads the slots, a reader that ignored the option bits would multiply by 1 and not by 0, and the record stays lasR's to the byte (`add_attribute_types`). Answered on 2026-12-22 (D66): (a) | Answered |
| OQ-87 | Bit 0 of the global encoding, the GPS time type, in LAS 1.0 and 1.1 files, where the field is reserved: it came with LAS 1.2. The writer sets it when the source has it and `version` 0 or 1 is asked for. Run in the reference image: lasR and `las2las -set_version` set it too. PDAL's writer, which does not write 1.0, sets it in 1.1 only when it is told to (`global_encoding=1`) or with `forward=all` from a source of LAS 1.2 or 1.4; by default, and from a source of LAS 1.1 whatever it is told to forward, it writes 0 (the review). `lasinfo` reads it in both versions, and warns "range violates GPS week time" when it is 0 beside adjusted times; PDAL does not show the field below LAS 1.2; lasR reads either. Options: (a) set it, as lasR and LAStools do. (b) Write 0, as the standard has it, the meaning of the times then being lost, with a warning. (c) Refuse adjusted times in these versions. Recommendation: (a): the versions are written only when asked for, and the bit is the only thing that tells the times apart. Answered on 2026-12-22 (D67): (a) | Answered |
| OQ-88 | Bit 3 of the global encoding, "the return numbers were made synthetically", of a source is not kept: `Header` (DM-8) holds the GPS time type alone. Run in the reference image on a copy of `version_1.4.las` with the bit set: lasR drops it too, `las2las` and `laszip` keep it, and PDAL keeps it with `forward=all` and drops it by default; `lasinfo` and PDAL show it without a word. Options: (a) as built and as lasR: 0. (b) Keep it for a file whose points all come from one source, as D16 keeps its GUID, in a version of 1.2 or more, 0 otherwise; `Header` gets a field. (c) Set it when any source has it. Recommendation: (b): the source said it of its points, and they are the same. Answered on 2026-12-22 (D68): (b), with V96 | Answered |
| OQ-89 | The most bytes of each kind of file that is read whole (IO-15). Without one, an `ept.json` that a server sent without end took 1.5 GB in 0.4 s and went on, and a remote `.vpc` the same until the process was killed (run in two reviews). Proposed: 16 MiB for `ept.json`: the ones seen hold 1 to 3 KB, and this leaves room for a schema of thousands of attributes and any WKT that is parsed (D75). 128 MiB for a hierarchy page: some 6 million nodes, where the largest page seen holds 488, enough for a writer that makes one page of a dataset of 3 · 10¹¹ points at 50,000 a node. 512 MiB for a tile: the largest of 77 seen holds 0.4 MB. 1 GiB for a remote `.vpc`: a feature like those of lasR's `bcts.vpc` takes 2.8 KB, so 200,000 make a file of 567 MB, and 1 GiB holds 370,000. A local `.vpc` file has 4 GiB, built: its length is known, and no server can make it grow. What a longer file means: an `ept.json` or a `.vpc` stops the run; a page or a tile is a unit that cannot be read (IO-17). What the user is told: the file, its length when it is known, and the most; for a `.vpc`, where real catalogs can come near the number, also to download the file, which is then read as a local one, or to raise the setting. Options: (a) these numbers, that of a remote `.vpc` being a setting (`HttpSettings`) and the others fixed, since a file so much longer than any seen is damaged or hostile; (b) every number a setting; (c) one number for all, a setting. Recommendation: (a) The review proposed less, for what it measured: up to 64 objects arrive at once, so the maximum of a tile counts 64 times (IO-14), that of a page as often as a server lists one (OQ-93), and parsing a `.vpc` of the smallest features takes 4.7 times its length. Answered on 2026-12-22 (D109): the numbers of the review | Answered |
| OQ-90 | `lasr info a.las b.las mistyped.las`: a file given one by one that is missing or cannot be read. D104 was decided for a file of a directory or of a VPC. Options: (a) the same for a file that the command line names: the others are printed, this one is listed as unreadable, exit status 1; a long list of files made by a shell (`tiles/*.las`) then behaves as the directory does, and a mistyped name among several no longer stops the command; (b) it ends the command with nothing printed, as built: a mistake in the command line is seen at once, but `tiles/*.las` with one damaged file hides all the others. The implementer proposed (a), and the reviewer would choose it. Answered on 2026-12-23 (D164): (a) | Answered |
| OQ-92 | The most that is read of the records of a file. A header of a few hundred bytes can claim 4 GiB of variable-length records, an extended record of 2^64 bytes or 2^32 of them, and a chunk table 2^32 chunks in a few bytes; a server can claim any length for the object, and a sparse local file has one. The check against the length of the file then holds nothing: a review saw a header with a WKT of 2^40 bytes make the reader ask for them all, and stopped it at 1.5 GiB. A catalog reads up to 64 headers at once. Options, each with what real files need and what the limit protects: (a) header and variable-length records: 16 MiB from the start of the file, as first built, or 4 MiB: a few kilobytes in real files; 4 MiB hold 64 records of the greatest length, or 21,800 descriptors; an error beyond; (b) payloads of a CRS and of extra-bytes descriptors in extended records: 16 MiB together, or 1 MiB: a WKT takes a few kilobytes and is not parsed beyond 100,000 bytes (D75), and 1 MiB holds 5,461 descriptors, where one for each of the 65,535 bytes a record can have takes 12.6 MB; beyond, the record is left in the file with a warning, and the points are read; (c) extended records: 10,000 and an error beyond, or 1,000 and a warning: a handful in real files; protects from a list, and from requests, without end; (d) chunk table, 10,000,000 chunks: 500 billion points in chunks of 50,000; 160 MB decoded, which the catalog does not keep (IO-33); beyond, the table is not used, which reads a file of fixed chunks from its start and refuses one of variable chunks. The first proposal was wrong on its cost: bytes exist up to three times while a header is read, so that a hostile header of 16 MiB held 50 MB, one with an extended payload of 16 MiB too 100 MB, and 64 of them 6.4 GB, not 1 GiB; and the windows of 10,000 records far apart, 657 MB, and the entries of a table of 3.3 KB, 269 MB, were not counted at all. With the lower numbers, and what is kept of metadata moved and not copied (IO-11), a hostile header holds at most 11 MB, and 64 read at once were measured at 306 MB, 700 MB if all were at their greatest together. The alternative of no limit for local files would leave sparse ones. Recommendation: the lower numbers, 4 MiB, 1 MiB, 1,000 and 10,000,000. Answered on 2026-12-22 (D134): the lower numbers for (a) to (c); (d), not asked, stays as built | Answered |
| OQ-93 | A bound of the metadata kept for the run (IO-11). It is kept without limit, and what is kept is what servers list and callers open: the pages of an EPT or a COPC hierarchy, as many as the hierarchy names, of 32 MiB each at most (D109; measured in the review: 32 pages of 16 MiB leave 546 MiB), and the first 64 KiB of each remote file of a catalog, 625 MiB for 10,000 files. Metadata on its way is not bounded either, since IO-14 never holds it back: as much as the limit of IO-6 times the maximum of the files asked for (measured in the review: 64 objects without end, of 16 MiB at most, held 1,050 MiB with `max_held_bytes` at 32 MiB). The options below bound what is kept, not what arrives. The 280 pages of the dataset of the remote benchmark hold 1.2 MB. Options: (a) at most 256 MiB, a setting, as for the read units of IO-12: beyond it, what was used longest ago is dropped, and fetched again if it is asked for again, so that no run fails and a run of many files costs requests; a page that a reader has parsed is not asked for again; (b) the same number, beyond which a run fails; (c) no bound, the memory being accounted for by P2a-4. Recommendation: (a) Answered on 2026-12-22 (D135): (a), with two refinements of the reviewer: a reader gives its raw bytes back once it has parsed them, and an object of more than a quarter of the limit is not kept | Answered |
| OQ-94 | The cells at the rim of a circle. A circle chunk reads the disc grown by the buffer, but it writes square cells, and the corners of those at its rim reach beyond that disc: with random centres, 23 of 740 cells for a radius of 15 m and cells of 1 m, and 86 of 1,304 for 100 m, cells of 5 m and a window of 25 m. Such a cell can miss points, and in a merged raster of circles that overlap, the lower circle's value is kept (DM-32) although another circle may have the whole cell. Options: (a) as lasR: the disc grown by the need of FX-15; (b) a larger buffer for circles, so that every written cell is whole: more points read, and the rims of all circles then differ from lasR's. With whole cells the area read grows by 5 to 24 %. The implementer recommends (a), which is what is written: a rim cell is cut by the shape of the query anyway. The reviewer of D136 takes (a) too. Answered on 2026-12-22 (D143): (a) | Answered |
| OQ-95 | The cells that only a window reaches. With a window larger than `res`, a point counts in cells up to `h` from it (FX-15), and at the edge of the catalog, in gaps between tight file boxes and in an empty corner some of these belong to no chunk's core region: 435 of 52,112 cells at 2 m and 160 of 8,676 at 5 m on the `bcts` tiles by file with a window of 3 `res`, 925 and 294 with one of 5 `res`. Options: (a) as lasR: a chunked run leaves them empty and a run in one chunk fills them, which was written first; the raster then depends on how the run was cut; (b) a chunk made by file, by grid or by a split also writes the cells that the window of a point in its closed core box can reach. Every chunk that writes a cell must then have read all its points, which needs a buffer of `2h + res` instead of `h + res`; the rule of DM-32 stays as it is, and nothing changes for a window not larger than `res`, nor for queries. Modelled on two axes, 700 random catalogs with tight boxes, L-shapes, gaps, diagonals and negative coordinates, by file, by grid and split: (b) with `2h + res` gave the raster of one chunk in all, a buffer a tenth of a cell shorter or `h + res` did not. It costs points read in the buffers: on the `bcts` tiles by file, at 2 m, 3.6 % more points than the files hold instead of 2.4 % for 3 `res` and 5.9 instead of 3.6 % for 5 `res`; at 5 m, 8.9 instead of 5.9 % and 15.0 instead of 8.9 %. The review could not break (b) in 1,599 more catalogs, and found that the pieces of a split rectangle must write only the cells of the whole one. The implementer recommended (b), and the reviewer chose it too, after the model. Answered on 2026-12-22 (D142): (b) | Answered |
| OQ-96 | A source whose GPS times are all 0, beside sources of the other encoding (D137). Many files of point format 1 hold no time but 0. (a) It counts, as its header says: nothing but reading all its points shows that they are 0, the refusal has to come before that, and 0 is a time in both encodings (midnight of a Sunday; 14 September 2011). The user removes `gpstime` or writes one file per source. (b) A file is refused only when a chunk with a time other than 0 is met, late, after hours of work. (c) The catalog reads such sources first. P1-4b built (a) and recommends it . Answered on 2026-12-23 (D139): (a) | Answered |
| OQ-97 | A source whose header gives the wrong encoding: bit 0 unset over adjusted times, which `lasinfo` warns of. This is common: `pdal translate` of a file of adjusted times writes the bit 0 by default and leaves the times as they are, and keeps the bit only with `global_encoding=1` or `forward=all` (run in the reference image on `gps/adjusted.las`), so that tiles that went through PDAL often have the wrong bit. Merged with a source whose header is right, D137 refuses a file whose times would all be adjusted. (a) The header decides, as built: the times are known only once they are read, and week times cannot be told from adjusted ones when they are small. The error says how many sources have each and that a header may be wrong; `las2las -set_global_encoding_gps_bit 1` corrects one. (b) Besides, an option of `write_las` that says which encoding the times have. (c) A warning in place of the refusal. The author and the reviewer recommend (a) now and (b) in P2a-7 . Answered on 2026-12-23 (D140): (a) now, with (b) in P2a-7 | Answered |
| OQ-98 | Points outside the declared box of their file (a stale header, DM-24) in a merged raster of metrics that do not stream. The metrics that stream take every core point inside the raster, whose grid comes from the declared boxes (DM-27); a point beyond it is in none, but where its window reaches the grid (FX-15). For the others a chunk writes the cells of its core region (DM-30), found from declared boxes before any point is read, and such a point can lie in a cell that no chunk writes. Options: (a) it may be missing from the raster, and the report counts the points outside their boxes, which is what is written; (b) such a point is an error when a metric does not stream: no silent difference, but a run fails on a header that is a little wrong; (c) the boxes are corrected from the data before planning: right, but every file is read twice. The implementer recommends (a), and the reviewer of D136 takes it too: lasR drops these points everywhere (V28), and the report says so. Answered on 2026-12-22 (D144): (a) | Answered |
| OQ-99 | An `ept.json` whose `points` is 0 while its hierarchy lists tiles with points. IO-44 leaves a source of zero points out; for a VPC the owner chose to open the file before believing a count of 0 (D72). lasR does not read `points` at all, and reads such a dataset. Options: (a) as built in P1-9: the dataset is opened, `points` is passed over with a warning, and the count is not known (D95); a dataset is left out only when its whole hierarchy lists no point and `ept.json` counts none; (b) left out with a warning on the word of `ept.json`, which costs one request in place of three and may lose every point. Recommendation: (a), the rule of D72. Answered on 2026-12-23 (D151): (a) | Answered |
| OQ-100 | A raise of the limit of IO-6 without a proof. D81 says that the limit is raised when a request started since the last raise has shown that it did no harm. The rule as compared in P1-5c did more, which nobody had noticed: after a fall more requests are in flight than the limit allows, and when they are fed their sum was higher than the limit and raised it without any proof. (a) Only a proof raises the limit, and each raise asks for a new one: as first built. It is slow after a link stopped for some seconds. The limit then falls to 1 or 2 with up to 64 bodies in flight; when they flow again it rises one step, all of them started before that raise, so that none is a proof, and nothing new starts until nearly all have ended. (b) As compared: the limit may also rise without a proof, to the number of requests in flight that are fed, up to half more. (c) Only a proof raises the limit, as D81 says, but a raise that lets no request start, because as many are in flight, asks for no new proof: nothing started that could give one. **Measured** by the reviewer, once each, 10 MB/s with nothing for 6 s of every 20 s, 400 bodies of 2 MB: 151.8 s with (a) and 111.9 s with (c) with headers at 0.28 s, 302.5 s and 124.9 s with headers at 1.5 s. **Simulated**, 5,000 drawn workloads: lost more reads than another of the three (a) 3, (b) 5, (c) 2; over twice the time of the best (a) 13, (b) 4, (c) 3; not ended in the time given (a) 34, (b) 31, (c) 33. Against (c): stops of 1.5 s in every 10 s, headers at 1.5 s, tiles of 250 KB, take 217 s against 165 s (simulated); and after a server refused requests, once the 5 s are over, one proof started before the refusals takes the limit back up to the number still in flight, one step in each interval, before any request sent since then has shown that the server serves again; no request starts by those steps, and the first that lets one start asks for a new proof afterwards. A second difference between the rule as compared and as built is kept in all three: the first carried proofs and counts of failures over from intervals in which no request waited, the second forgets them, as IO-6 says; that changed 189 of the 5,000 workloads, 3 slower by more than 1.25 times and 3 faster, and lost no read. Recommendation: (c), which keeps to D81 and cures what (a) costs. Answered on 2026-12-23 (D148): (c). Found after the answer: with a server that answers 503 above 8 requests at once, 60 objects of 8 MiB take 110 s with (c) and 89.5 s with (a), and draw 15 refusals against 10, measured | Answered |
| OQ-101 | An `ept.json` listed by a VPC. IO-46 refuses it. lasR takes it for a LAS file and fails when it reads the first chunk, or at the start without `proj:bbox`; PDAL 2.9 reads it, through `readers.stac` (all 3,002 points of the synthetic dataset; both run in the reference image). Options: (a) refused, as built: a run reads one EPT source, given alone (IO-37), as in lasR; (b) accepted when it is the only feature; (c) accepted among files, which would make a run read several datasets, each opened when the catalog is built, in the scale of the first source. No VPC that lists one was found. Recommendation: (a) for version 1. Answered on 2026-12-23 (D152): (a) | Answered |
| OQ-102 | A relative name with `#` or `?` in a VPC read from S3. An S3 location takes neither (IO-2), so that such a name was refused, though S3 allows both in a key. Options: (a) refused, as first built: no file with such a name can be listed; (b) `#` is part of the key, which S3 has no other use for, and `?` is refused with a message that names the character and a way out, since it may start a signature that would be printed as part of a name; (c) both are part of the key: a signature pasted by mistake is asked for as a name and shown in messages. The reviewer of P1-9 recommended (b). Answered on 2026-12-23 (D153): (b) | Answered |
| OQ-103 | What a failure that lasts after all retries (a timeout, a lost connection, 503) means with `--allow-missing`. IO-17 lists the unit as missing; D145 says that missing is only what is absent or refused. Options: (a) the unit is missing, as built; (b) the run ends with the cause. Answered on 2026-12-23 (D149): (b) | Answered |
| OQ-104 | `lasr info` over several sources when S3 refuses the credentials or the bucket of one. Options: (a) the others are reported and that one is named, as D104 says of an unreadable file; (b) it stops, as a run does (D145). Answered on 2026-12-23 (D150): (a) | Answered |
| OQ-105 | What the end of the signature of a plain HTTPS link (`https://…?X-Amz-Expires=…`) during a run means with `--allow-missing`. The server then refuses each page and tile that is left, which IO-17 took for units that may not be read. Options: (a) they are missing, as built; (b) the run ends with the cause, as for S3 credentials that expire (D145). Since a 403 is also what a server says of one object that may not be read, (b) needs a sign of a signature: the query string. Answered on 2026-12-23 (D154): (b), on 400 and 401 always and on 403 only with a query string | Answered |
| OQ-106 | Several GeoTIFF key directories in one LAS file that disagree. lasR takes the last and warns, PDAL takes the first (V165), and lasr-rs took the first without a word. Options: (a) the first, as PDAL, with a warning when the definitions disagree, recorded as a difference from lasR; (b) the last, as lasR; (c) such a file is refused. Recommendation: (a). Answered on 2026-12-23 (D155): (a) | Answered |
| OQ-110 | How many pages the search for the probe tile of an EPT dataset may read. It ends after 16 tiles that do not serve (D108), and pages do not count (IO-38). They are read one after the other, so that a remote hierarchy whose pages lead to other pages and to no tile makes opening the dataset take as many requests in a row, up to the 8,388,608 nodes of D147; with `--allow-missing` pages that are not there do so too, about 5 days at 50 ms a request (computed, not run). No real dataset like this is known: the tile of the root or one of its children is nearly always there. Options: (a) as built: no limit but that of D147, and an interrupt ends it; (b) opening fails, with the first cause, once 16 pages had to be left out, or 1,000 were read, before a tile served; (c) the pages of one depth are read together, as a query reads them: faster, still without a limit, and with requests that the search may not need. Recommendation: (b): a dataset in this state is not one to go on with. Answered on 2026-12-23 (D157): (b) | Answered |
| OQ-111 | What a hierarchy of an EPT dataset that is found to be too large (D147) means for the run. Of a remote dataset the pages are read as the chunks need them, so that it can be found after some chunks were made. Options: (a) the run ends, also with `--keep-going`; (b) the chunk fails, and with `--keep-going` the others run. Answered on 2026-12-23 (D159): (a) | Answered |
| OQ-112 | Whether the list of missing tiles of an EPT dataset has a bound as that of its pages has (D147). A page of 32 MiB can name a million tiles that are not there, and the list with their locations and reasons took some 0.6 GB, 1.1 GB at the peak. Options: (a) the first 1,000 named, the others counted with their points; (b) every tile named. Answered on 2026-12-23 (D160): (a) | Answered |
| OQ-113 | What a point of a COPC file outside the cube of its node means for the run, once a query left nodes out (D86). For EPT it ends the run (D132), also with `--keep-going`; for COPC it is `Error::CopcHierarchy`, an error of one file. Options: (a) it ends the run, as for EPT; (b) the chunk fails, and chunks done before that may be short stay in the output. Answered on 2026-12-23 (D161): (a), built in P1-7d | Answered |
| OQ-115 | A 403 after a redirect, for a link of which only one end has a query string (D154). Many archives answer a plain link with a redirect to a signed one, made anew for each request, whose signature hardly expires during a run: a 403 there is more likely of the object. The other way round, a signed link may lead to a URL without a query string. D154 speaks of "the URL". Options: (a) a query string in the link given or in any URL that a redirect led to ends the run, as built: nothing is left out in silence, but with `--allow-missing` a run stops at a unit of such an archive that may not be read; (b) only that of the link given counts; (c) only that of the URL that answered counts. Answered on 2026-12-23 (D158): (a) | Answered |
| OQ-116 | A local file that cannot be read for a reason that may pass (no file descriptor left, a disk error, a network drive that went away) with `--allow-missing`. IO-17 took every local error for one of the file; the review of P1-6d used up the descriptors, and a local EPT dataset gave 31 points and listed 6 tiles as missing. Options: (a) the unit is missing, as built; (b) the run ends, as for remote data (D149), unless the file does not exist, may not be opened or is no regular file. Answered on 2026-12-23 (D162): (b) | Answered |
| OQ-117 | A remote tile that arrives whole and is no LAS or LAZ file at all, such as a sign-in page sent with 200 once a session has expired, with `--allow-missing`. IO-17 takes it for a damaged tile. Options: (a) the tile is missing, as built; (b) the run ends, and only a tile that begins as LAS and is damaged is left out. Answered on 2026-12-23 (D163): (b) | Answered |
| OQ-118 | A remote EPT hierarchy page that is no JSON at all, with `--allow-missing`: the sign-in page of OQ-117 may come in place of a page as well as of a tile, and the page then leaves out every node below it. D163 speaks of tiles. Options: (a) the page is missing, as built (IO-39, D91); (b) the run ends when the page does not begin as a JSON object, and only one that does and makes no sense is left out. Answered on 2026-12-23 (D165): (b) | Answered |
| OQ-120 | A request of metadata in flight that nobody waits for any more (IO-11), such as the headers of later files after the error of a catalog (IO-45), when the run goes on. Options: (a) it ends by itself, as built: it is not retried, but it holds its place under the limit until its answer is complete or its timeouts end it, 30 s with a server that never answers and 80 s at most before the body with the defaults; a read that comes meanwhile can wait as long when every place is taken, unless the limit rises; (b) its connection is closed: the place is free at once, but the next request opens a new connection, TCP and TLS, also where the answer was about to arrive, the server sees as many aborted requests as were in flight, and the client needs a way to end one request, where today it can only end all (EN-43); (c) its connection is closed when it has not ended after some seconds: that frees the places which a server that hangs holds and costs a healthy one nothing, with one more number to choose. Recommendation: (a), until `lasr info` or P2b-4b shows on a real host that the wait matters, and then (c). Answered on 2026-12-23 (D169): (a); P2b-4b looks at it again on real hosts | Answered |
| OQ-121 | A cancel on Windows (5.2, EN-43): the shutdown of a socket wakes a thread blocked in a read on it on Linux and macOS, not on Windows, where the read ends when the server closes its side or at the idle timeout (IO-8). A server that hangs or went away therefore keeps a thread and a connection for each request in flight, up to 64, with the part of each body received so far, for up to 30 s after a run was cancelled; no reader waits for them, and the end of the program ends them. It matters to a program that goes on after a run, as one that embeds lasr-rs. Found by a test on Windows in the pull request of P1-5g, which held a body; the client has behaved so since P1-5. Options: (a) leave it, bounded by the idle timeout, as built and written in 5.2; (b) wait for bytes a second at a time and look between two waits whether the run was cancelled: no `unsafe`, but Microsoft's documentation calls the state of a socket indeterminate after a receive that timed out, so bytes could be lost; (c) cancel the read with `CancelIoEx`: right and at once, but it needs `unsafe` in `lasr-io`, which QR-15 forbids, and a transport of its own under `ureq`. Recommendation: (a), until something embeds lasr-rs on Windows, and then (c). Answered on 2026-12-23 (D177): (a); looked at again before a program embeds lasr-rs on Windows | Answered |
| OQ-125 | Extra-bytes descriptors in variable-length records. D134 limits those in extended records to 1 MiB, 5,461 of them, and those in variable-length records only by the 4 MiB of the header, which hold 21,483. Each becomes an attribute with its name, its description and, when it is carried as opaque bytes, a copy of its descriptor. A header made so takes 32 MB, 64 read at once 1.2 to 1.4 GB measured and 2.1 GB at the same moment, where the owner was told near 1 GB; and the catalog keeps 13 MB of each such file for the run, 13 GB for 1,000 of them (computed). Real files have a handful. Options: (a) as built, with the figures corrected; (b) the limit of extended records for these too: descriptors beyond 1 MiB are not read, with a warning, and the bytes they describe are carried unread, so that such a header takes 15 MB and 64 of them 600 MB, 1 GB at the same moment, and about 4 MB is kept of each file (measured on a file with that many descriptors and 58,000 other records); (c) a file with more is refused. Recommendation: (b). Answered on 2026-12-23 (D166): (b) | Answered |
| OQ-126 | An opaque extra-bytes attribute, such as a pair of `u16`, whose descriptors in two merged sources give the same type with another scale or offset, or of which only one has a descriptor, which can be when it has no name. D179 and D184 do not name it: the bytes fit, but a reader of the merged file would scale those of the later source by the descriptor of the first, and so read other values. Options: (a) an error before anything is written, as DM-9 says; `check_schema` of `ept/tile.rs`, which passes such a tile of an EPT dataset today, would then compare them too; (b) the bytes are kept, with a warning. Recommendation: (a). Answered on 2026-12-23 (D185): (a) | Answered |
| OQ-127 | `lasr info a.las tilse/`: an input that is not there and whose name does not say that it is one file or one dataset, a mistyped directory for example, or a directory that cannot be listed. D164 speaks of a file. Options: (a) it ends the command with nothing printed, as built: it stands for an unknown number of files, and `unreadable` lists sources; (b) it is named in `unreadable` too and the others are printed, with the exit status 1, so that no typing mistake stops the command. Recommendation: (b) Answered on 2026-12-23 (D167): (b) | Answered |
| OQ-128 | `lasr info` over many files of a host that does not answer. Each file is asked for with the timeouts and the retries of IO-8 and IO-9 and named, as D104 says, and nothing is printed before the last one. Measured on 2026-12-23 against a server that takes connections and never answers, with the times divided by 300: 3.2 minutes for 1 file and 28 for 16, since the limit of IO-6 falls to one request at a time, so that a thousand files would take about two days (calculated); on a host that refuses connections 200 files took 24 s. Options: (a) as built: every file has its chance, and the user interrupts; (b) once a few files of a host in a row failed after all their retries because it could not be reached or did not answer, and none of its files was read, its other files are not asked for and are named with a message that says so; (c) the command stops at the first such failure, as a run does (D149), and the others are not printed. Recommendation: (b), after 3 files Answered on 2026-12-23 (D168): (b) | Answered |
| OQ-129 | `lasr info` over many files whose server redirects each request to another server that does not answer, as archives do that sign links to their storage. D168 speaks of a server that does not answer, and one that redirects does: each file is asked for with all its retries, so that a thousand could take about two days, as before D168 (calculated, from 28 minutes for 16 files). Options: (a) as built: a redirect is an answer, and the server is never given up for it; (b) a file whose redirect leads to a server that does not answer counts among the 3 in a row of the server that is named, so that the others are not asked for, though they might be redirected elsewhere. Recommendation: (b) Answered on 2026-12-23 (D170): (b) | Answered |
| OQ-130 | `lasr info` over many files of a server that answers each request with a status that is tried again, such as 503. Such a server answers, so it is not given up (D168), and as it gives no file its files are asked for about 3 at a time (IO-45), each with its 5 retries: about 35 minutes for 1,000 files (calculated from 71 s with the waits divided by 30), where 64 at a time took about 2. Options: (a) as built: every file has its chance, and the user interrupts; (b) a file that ends this way counts among the 3 in a row, so that the server is given up after about 7 s and its other files are named without being asked for. Recommendation: (b). Answered on 2026-12-23 (D186): (b) | Answered |
| OQ-131 | `lasr info` over many files of a server that sends the headers of each answer and then nothing, or too little, of its body. It answers, so by D168 and D186 it is not given up, and each file costs its 6 attempts, each up to the idle timeout of 30 s: 3 files took 13.5 s with the times divided by 30, 6.7 minutes, so that 1,000 would take about 37 hours (calculated). A body that is cut each time costs the retries alone, about 35 minutes for 1,000 files. Options: (a) as built: every file has its chance, and the user interrupts; (b) a file whose request still fails after all retries counts among the 3 in a row whatever the reason, so that the server is given up after 7 minutes at most. Recommendation: (b), since such a failure says nothing of the file either. Answered on 2026-12-23 (D187): (b) | Answered |
| OQ-135 | A message in JSON sent with 200 in place of a remote EPT hierarchy page, such as `{"error": "session expired"}`, with `--allow-missing`. D165 ends the run for an answer that does not start like an index page, and this one does: it begins with `{`. Options: (a) the page is left out as damaged, with a warning, and every node below it, as first built; (b) the run also ends when the answer is a whole JSON object that has members and none of them is named like a node (`D-X-Y-Z`): no writer makes such a page, damaged or not, while one that is cut, or has one bad entry among good ones, is still left out. Answered on 2026-12-23 (D171): (b) | Answered |
| OQ-136 | A sign-in page sent with 200 in place of a whole remote LAS or LAZ file, with `--keep-going`, when the file is opened after the catalog was built, as one that a VPC describes. One in chunks, without a length or longer than the first 64 KiB asked for is a server that ignores `Range` and ends the run (IO-15); a short one with a `Content-Length` was an error of that file. Nothing is left out in silence: the error names the file, its chunk is recorded as failed and the exit status is 1 (EN-44). But the run goes on, and each later chunk may fail so, while a 401 at the same place ends it (D149). Options: (a) the chunk fails, as first built: `Error::concerns_run` is false for a file that is no LAS file; (b) the run ends when a remote file does not begin with `LASF`, by the rule of D163. Answered on 2026-12-23 (D172): (b) | Answered |
| OQ-137 | An empty answer with status 200 to a read of a whole tile or hierarchy page of an EPT dataset. It ended the run (D163, D165) at once, and a gateway in trouble may send one where another sends 503. Options: (a) as first built: one glitch of a gateway stops a long run, with its cause named; (b) it is retried as IO-9 retries a 503, and ends the run when it lasts, at the cost of a few requests for a file that really is empty. Answered on 2026-12-23 (D176): (b) | Answered |
| OQ-141 | The most chunks of a run (EN-42). A `chunk` in the wrong unit asks for any number of them: 0.5 m over 1 km² makes 4 million. lasR has no limit and fills the memory. Options: (a) as built: more than 1,000,000 chunks by grid, or pieces of an automatic split, is an error before anything is read, and chunks by file and by query have no limit, being as many as the user gave; (b) the same with a setting that raises it; (c) no limit, and the run ends when memory does. Recommendation: (a), which at 100 m still covers 10,000 km². Answered on 2026-12-24 (D198): (a) | Answered |
| OQ-142 | The index of a chunk when sources flagged `noprocess` or queries that meet no source make none. DM-19 says that a query keeps its index; DM-17 said nothing. The index is what `chunk_id_below` tests (EN-47). Options: (a) as built: a chunk by file has the index of its source, with gaps, as in lasR; (b) consecutive numbers by file, which differ from lasR under `stop_if`. Recommendation: (a). Answered on 2026-12-24 (D199): (a) | Answered |
| OQ-143 | A rectangle query over several sources, one or more of them octrees, that holds more points than the split target. EN-12 splits a rectangle "on an octree source". Options: (a) as built: it is split only when the declared box of one source alone touches the rectangle, and else processed whole, within the budget (EN-25); (b) it is cut along the octree of the first source, and the others are read for each piece by region, which for octrees that are not aligned decodes nodes several times. Recommendation: (a), and (b) if such queries turn out to be common. Answered on 2026-12-24 (D200): (a) | Answered |
| OQ-144 | What identifies a piece of a chunk that was split, where the specification speaks of the chunk index. Options: (a) as first built: the pieces share the index of their chunk, so that a split renumbers nothing, and the order of outputs and the seed of `sampling_*` (EN-30, EN-41) go by the place in the order, which is unique; the seed of every later chunk then depends on the split target; (b) all chunks are numbered again after a split, so that the index and the seed of a later chunk depend on the split target; (c) as built now: the pieces share the index, outputs are ordered by the place, and the seed comes from the index and the number of the piece, which are unique together and do not move when an earlier chunk is split. Recommendation: (c). Answered on 2026-12-24 (D201): (c) | Answered |
| OQ-145 | Points of a file with a stale header that lie in a query whose chunk does not read the file, since its declared box does not touch the query, or that made no chunk. DM-24 spoke only of chunks by grid. Options: (a) as built: such a point counts among those without an owner in the run report, when its unit is read at all; (b) only runs by grid count them. Recommendation: (a), since the user asked for the region and does not get the point. Answered on 2026-12-24 (D202): (a) | Answered |
| OQ-146 | A source of which a chunk takes only buffer points (DM-9). As DM-9 was written, it could stop a run whose files are each written by themselves, for an attribute that no stage uses; and by grid the first source in catalog order that meets the buffer gave the chunk its schema and scale, so that a chunk could lose an attribute of its own points to a neighbour, and a larger buffer could change its values. lasR opens its reader on the first file that meets the box with its buffer (`FileCollection::get_chunk_with_query`, read, not run). Options: (a) every source counts alike, as it was written; (b) such a source is held to the rules only for the attributes that stages use of buffer points, which the filter of the reader counts among, all of them with `keep_buffer`, the rest reading as 0 with a warning; it decides the schema only when no source gives more; and if it gives a point of the chunk after all and does not fit, that chunk fails: those done before are whole, so that a run with `--keep-going` goes on (EN-44). Built: (b), which is recommended. Answered on 2026-12-24 (D193): (b) | Answered |
| OQ-147 | An extra-bytes attribute that differs between the sources of a chunk and that the run does not read (EN-11), as in a `summarise` without metrics of it. D179 and D184 speak of merged files, which hold every attribute. Options: (a) it is not checked, since no result depends on it; (b) it is an error as in a merged file. Built: (a), which is recommended. Answered on 2026-12-24 (D194): (a) | Answered |
| OQ-148 | A merged file of chunks that have different first sources. The points of a later chunk are converted to the schema of their chunk, then to that of chunk 0 (IO-27): an attribute that chunk 0 and a source of the later chunk have, and the first source of that chunk lacks, is lost on the way, with the warning of DM-9, also when the types of the two do not fit, where D179 demands a stop; coordinates and scan angles can be rounded twice. Options: (a) so, as IO-27 has it; (b) when a run writes a merged file, every chunk is read in the schema and scale of chunk 0, so that nothing is lost and all is rounded once, but the numbers that the other stages of the run see are then those of chunk 0 too. `ChunkSchema` serves both; P2a-4f and P2a-7 build one. Recommendation: (b). Answered on 2026-12-24 (D195): (b) | Answered; built by P2a-3b, P2a-4f and P2a-7 |
| OQ-149 | Undocumented extra bytes without a name (type 0) in one source, and bytes that no descriptor covers at the same place in another. DM-9 says that undocumented bytes count as bytes without a descriptor, D185 that a descriptor which only one of two sources has is an error. Options: (a) an error; (b) they go together, since type 0 says nothing that could be read wrongly. Built: (a), the stricter, which is recommended: such files are rare, and the message says what differs. Answered on 2026-12-24 (D196): (a) | Answered |
| OQ-150 | Names of typed extra-bytes attributes that are not UTF-8. The reader replaces the bytes that are not, so that two names which differ only in them are one for DM-9, and values of two fields could go into one. Options: (a) as built, since two such names of one type and scale in the files of one run are hardly met; (b) an attribute keeps the bytes of its name, and these are compared; (c) such a name is an error in a chunk of several sources, which would refuse tiles that all have one Latin-1 name. Recommendation: (a). Answered on 2026-12-24 (D197): (a) | Answered |
| OQ-151 | What a merged output holds of a chunk that failed with `--keep-going`. In streaming mode the first batches of a chunk may be in the file when a later one fails, and EN-44 says only that the result lists nothing of a failed chunk. Options: (a) the sink is told that the chunk ended incomplete and takes back what it wrote of it, for a LAS or LAZ file by cutting it where the chunk began, as built in the runner (P2a-4b) and left to the writer (P2a-7); (b) the points written stay, and a file holds a part of a chunk without a word in it; (c) the pieces of a chunk wait until it is complete, which holds back a chunk larger than the limits of EN-30 for ever. Recommendation: (a). Answered on 2026-12-24 (D212): (a) | Answered; the writer's part is built by P2a-7 |
| OQ-152 | A panic in the work of a chunk, in a stage or while its points are decoded, with `--keep-going`. EN-44 ends the run for a panic while a header is read, a defect that says nothing of the file. Options: (a) the chunk has failed, as after any error of it, and the others run, as built: the stages are shared and never changed (6.5), so that nothing of the panic is left, and most such defects are met on the points of one chunk; the message says that it is a defect to be reported, and the exit status is 1; (b) the run ends. A panic of an output ends the run in both. Recommendation: (a). Answered on 2026-12-24 (D213): (a) | Answered |
| OQ-153 | Numbers that EN-22, EN-24 and EN-30 leave open. As built, none measured: at most two chunks at once for each thread of the pool, so that some wait for data while others compute; 64 MiB in memory and 16 GiB in the spill file for the pieces that wait at each ordered output; a budget of 1 GiB when the system does not tell its memory. Options: (a) these, checked on the benchmark tiles and on the replay of the remote query by P2a-4f, which has readers and stages; (b) more chunks at once with few threads, for remote sources whose requests wait longer than the points take to decode, which read-ahead (IO-14) is to cover; (c) no limit of the spill file but the disk. Recommendation: (a). Answered on 2026-12-24 (D214): (a) | Answered; checked by P2a-4f |
| OQ-154 | The limit of the control group when others share the group. The limit itself says nothing of what other processes of the group hold: a job of 8 GiB whose other program holds 6 would have a budget of 4.8 GiB. Options: (a) the limit alone; (b) at each level the limit less what the group holds and cannot give back, so that "available" means the same as for the system, as built and as EN-22 says. What it can give back is its file cache, the inactive and the active part: both are taken back when memory is short, and the active one alone can be most of what a group holds (51 of 83 GB in one that was looked at), so that `memory.current` less `inactive_file`, which container tools show, would leave much too little. `memory.high`, above which the kernel slows a group down and does not end a process, counts as a limit too. Recommendation: (b). Answered on 2026-12-24 (D215): (b) | Answered |
| OQ-155 | Signals beside the interrupt (EN-45). `SIGTERM`, which batch systems, `docker stop` and `systemd` send, and `SIGHUP`, which comes when a terminal is closed, end a program that does not listen to them at once, and outputs that were not committed stay under their temporary names. Options: (a) only the interrupt is listened to; (b) both cancel the run in the same way, with the exit statuses 143 and 129 that a shell gives for them, and only a `SIGINT` that comes half a second or more after the first of any of the three ends the program at once, since one signal often comes twice, as EN-45 says. On Windows only Ctrl-C and Ctrl-Break are listened to in both. Recommendation: (b). Answered on 2026-12-24 (D216): (b) | Answered |
| OQ-156 | The longest read unit that is asked for whole on the word of a table, when no engine gives a memory budget (`max_unit_bytes`, EN-42): `lasr-io` used as a library. Options: (a) 4 GiB, as built: neither a LAZ chunk nor a node of COPC can be longer, so that no sound file is refused; what arrives is still only what a server or a file really has; (b) 1 GiB, which protects a small machine and refuses a LAZ file of one large chunk; (c) no limit. Recommendation: (a). Answered on 2026-12-24 (D220): (a) | Answered |
| OQ-157 | What a unit longer than the memory budget means for the run (EN-42). Options: (a) it ends the run, whatever `--allow-missing` and `--keep-going` say, as built: the file may be sound, and leaving the unit out would make the result depend on the memory of the machine; the user raises the budget; (b) it is a unit that cannot be read (IO-17), so that `--allow-missing` leaves it out with a warning, which lets a run over many files go past a damaged table. Recommendation: (a). Answered on 2026-12-24 (D221): (a) | Answered |
| OQ-158 | What the I/O layer takes of a small memory budget (EN-23). Its three limits are 1 GiB together with the defaults, more than all of a budget of 1 GiB. Options: (a) at most half of the budget, a quarter for the bytes not decoded yet and an eighth for each cache, as built (`SchedulerSettings::with_budget`): a small budget reads less ahead, fetches more units again, and never fails, but costs requests when tiles of uneven length are stopped (IO-14): 200 tiles of 1 MiB, some of 8 MiB, took 200 requests with 512 MiB for the bytes not decoded and 209 with 64 MiB, and 200 of 200 KiB, some of 4 MiB, 220 to 222 with 32 MiB; (b) the defaults whatever the budget, chunks then running alone (EN-24); (c) shares that the engine chooses from the plan, which knows how much its chunks share. Recommendation: (a), and (c) if QR-4 shows a need. Answered on 2026-12-24 (D222): (a) | Answered |
| OQ-159 | Memory that the allocator of the system keeps after it was freed. The threads of glibc each keep what they freed: with 64 bodies without end, of up to 16 MiB each, under a setting of 32 MiB, a run took 749 and 809 MiB resident with glibc as it comes, 68 MiB when blocks of 128 KiB go back to the system, 80 MiB when those of 4 MiB do, and 133 MiB with two arenas (debug builds). The budget of a run is meant for the memory of the process (EN-22, EN-28), and what lasr-rs counts is only a part of it. Options: (a) nothing now: P2a-4f measures a whole run, holds it to its budget by what the system reports and not by what is counted, and takes one of the others if that fails; (b) `lasr` sets the size from which glibc gives blocks back when it starts (`MALLOC_MMAP_THRESHOLD_`, or `mallopt`, which needs `unsafe`), on Linux alone; (c) `lasr` sets the number of arenas in the same way (`MALLOC_ARENA_MAX=2`, or its `mallopt`); (d) another allocator, a dependency of native code. Recommendation: (a), then (b) if the measure shows it. Answered on 2026-12-24 (D223): (a) | Answered |
| OQ-161 | A chunk of point formats 6 to 10, or the list of the chunks of a table, that takes more than a run may hold of a unit (EN-42), in a file that may be sound. Options: (a) an error that ends the run, `--keep-going` or not, and says the length and the limit, as built: nothing is lost in silence, and the same run gives the same points on a machine with more memory; (b) the chunk fails, and `--keep-going` leaves it out: what a run gives then depends on the memory of the machine; (c) each layer is streamed from its own range, so that no chunk is too long: up to 9 requests and more side by side for each chunk, and work inside the decoder of `laz`, for a chunk of more than 4 GiB by default, where ordinary writers put 50,000 points in one; (d) such a unit is read alone, with a warning, up to a fixed limit. Recommended: (a), with the whole memory budget of the run as the limit (EN-22). It covers (d): a unit up to the whole budget is read alone, with the warning of EN-25, and one beyond it could not be held. Answered on 2026-12-24 (D217): (a) | Answered |
| OQ-162 | How much of a remote header the catalog keeps for the reader of the points (D74, IO-33). Options: (a) up to 16 KiB a file, as built: ordinary headers take 1 to 6 KB and cost no second request, one of 99 fixtures, with 45 KB, costs one, and 10,000 files hold 164 MB at the very most; (b) every header, up to 6 MB for a hostile one, so that no file costs a second request and a catalog has no useful bound; (c) up to a sum for the whole catalog, which spares more requests, and makes them depend on the order in which the files are read. Recommended: (a). Answered on 2026-12-24 (D218): (a) | Answered |
| OQ-163 | A remote file that is replaced by another of the same length between the catalog and the read of its points. Before D74 its header was read again with the points; now the points are read with the header that the catalog kept, without a word. IO-1 promises only that another length is an error. Options: (a) the length only, as first built; (b) the catalog also keeps `ETag` and `Last-Modified`, and where one differs at the first answer for the points, the header is read again: one that is the same goes on, since servers behind a balancer give different tags for one file, and another one is the error that the file changed. It costs a request only where a tag differs. Recommended: (b), in P2a-4e. Answered on 2026-12-24 (D219): (b) | Answered |
| OQ-166 | An output of `write_las` that ends neither with `.las` nor with `.laz`. LASlib goes by the extension and writes text, other formats, or a LAS file under another name than the result gives (V226). Options: (a) an error with the pipeline, before anything is read, as built; (b) as lasR, which needs a writer of text that nothing else asks for; (c) a LAS file under the name as given. `a.copc.las`, which no option of COPC makes, is written as `a.las`, as lasR does. Recommendation: (a). Answered on 2026-12-24 (D204): (a) | Answered |
| OQ-167 | Whether an output is sent to the disk (`fsync`) before it takes its name (EN-37). Without it a power cut can leave an empty or cut file under the final name on some file systems, and some network disks say that they are full only then. Measured on 2026-12-24 on the development machine (ext4 on a cloud disk, other work running): 11 to 44 ms more for each file of 100 kB, and no difference beyond the noise for files of 20 MB and 1 GB. Options: (a) always, as built; (b) never; (c) a setting. Recommendation: (a): the coordinator of a chunk waits, not a thread of the pool. Answered on 2026-12-24 (D205): (a) | Answered |
| OQ-168 | A `.lax` index that lies beside an existing `a.las` or `a.laz` when the output of that name replaces the file. It describes the points of the old file: lasR and other LASlib programs then use it (V86), and lasr-rs drops it with a warning or ends a later run with an error (IO-48, D191). Options: (a) it is left, as lasR does, and as built; (b) it is left, with a warning that names it; (c) it is removed when the new file is committed, as IO-56 does with a stale `.aux.xml`. The old index is wrong unless the new file holds the same points in the same order, as after a rerun. But `a.las` and `a.laz` share `a.lax`, so that removing it could take the index of an input, and a run does not delete a file that it did not make. Recommendation: (b). P2a-7 would build it. Answered on 2026-12-24 (D206): (b) | Answered; built by P2a-7 |
| OQ-171 | What else keeps a chunk from being cut by the automatic split (EN-12). `head n` keeps the first n points of each chunk (FX-16) and `info` prints a text for each (ST-2): cut into 4, a by-file chunk of a COPC file would keep 4n points and print 4 texts. A `write_las` with `keep_buffer` to one file for the run writes the points of the buffer of each chunk: cut, the points along the inner cuts would be written more than once. EN-12 named none of the three. Options: (a) all three prevent the split; (b) `head n` and the merged file with buffers do, and the text of `info` is printed once for the pieces of a chunk, as built: it describes the source and needs no point, and a diagnostic stage must not make a large octree load whole; (c) none does. Recommendation: (b). Answered on 2026-12-24 (D208): (b) | Answered; `info` prints one text for the pieces (P2a-6b) |
| OQ-172 | What `set_crs` does with a WKT that cannot be parsed, or that is longer than is parsed, and what with a code outside the EPSG table that comes with a WKT. DM-37 named neither. They are two questions. The WKT: lasR fails on one that GDAL cannot import. Options: (a) an error at plan time, as built; (b) the text is taken as it is, with a warning, as the WKT of a file is. Recommendation: (a): a text typed into a pipeline can be corrected, one in a file cannot. The code: lasR takes any code of PROJ's database and ignores the WKT (V57): it runs with 9473 and with 5713 beside a WKT, and fails with 999999 (run in the reference image). Options: (a) an error, as for the code alone; (b) the code is accepted and is the one reported, with a warning when the root of the WKT carries another, as built. Recommendation: (b): the WKT is the CRS, and the table, which lacks many valid codes, has nothing to add to it. Answered on 2026-12-24 (D209): (a for the WKT, b for the code) | Answered |
| OQ-173 | What a stage does with a name that the points lack when the source has extra-bytes descriptors that were not read (D166, more than are read). The plan asks for an error where a condition, a metric or a stage names one. `add_attribute`, `remove_attribute(s)` and `keep_attributes` accept an unknown name otherwise. Options: (a) an error for all of them, as built: an attribute would be there twice, stay, or be lost without a word; (b) an error only where a value is read or written, a warning for the others. Recommendation: (a): such a file is damaged or made to do harm, and the message names the cause. Answered on 2026-12-24 (D210): (a) | Answered |
| OQ-176 | For how many chunks at a time the units are listed. The cache of read units (IO-12) wants to know every chunk that needs a unit, and a run can have a million chunks over files of a million units (EN-42). Options: (a) for a window of chunks that follow each other, as built: up to 4,096 chunks, 128 open sources and 1,048,576 uses of a unit; a unit that chunks of two windows need can be read twice; (b) for the whole run, with an error above a limit. Recommendation: (a). Answered on 2026-12-24 (D224): (a) | Answered; built |
| OQ-177 | Which chunk decides the schema of a merged file when `stop_if` stops the first ones. D195 names chunk 0. Options: (a) the first chunk whose points are read, as built; (b) chunk 0 all the same: the file would take the attributes and the scale of a source of which it holds no point. Recommendation: (a). Answered on 2026-12-24 (D225): (a) | Answered; built |
| OQ-178 | Whether an uncompressed LAS file is read in pieces whose boxes are kept, as IO-49 says for the chunks of a LAZ file. Options: (a) yes, by the million records, as built: 16 bytes for each piece, and later chunks leave out what lies beside them; (b) no: each chunk reads the whole file. Recommendation: (a). Answered on 2026-12-24 (D226): (a) | Answered; built |
| OQ-179 | When the points of a chunk of an octree source are held against the limit of DM-12. To know them exactly takes the hierarchy of its region, which EN-14 reads for the chunks about to run. Options: (a) of local sources while the run is planned, whenever they have more points together than the limit, which costs no request; of remote ones while the run is planned for a chunk that could reach the limit if its part of the box were four times as dense as the whole, else when its units are listed, as built; the error of a chunk found later comes after files of other chunks may have been written; (b) for every chunk of every source while the run is planned, which reads the whole hierarchy of a large remote dataset first. Recommendation: (a). Answered on 2026-12-24 (D227): (a) | Answered; built |
| OQ-183 | How often the first bytes of one remote file are read again because its `ETag` or `Last-Modified` is another (IO-1, D219). Servers behind a balancer have a tag each, and some servers make one for every answer. Options: (a) up to eight times for a new tag and eight for a new date of each open file, after which the one that keeps changing means nothing, and up to eight times for one attempt of an answer whose version no reading shows, as built: a balancer costs a few requests for each server, a server with a tag for every answer eight, and a file that is replaced after that is found by its date or its length alone; (b) without a bound, which can double the requests of a run; (c) once, at the first answer for the points, which misses a file that is replaced later. Recommendation: (a). Answered on 2026-12-24 (D228): (a) | Answered; built |
| OQ-184 | What is compared of a remote file whose `ETag` or `Last-Modified` changed (IO-1, D219). Options: (a) its first 64 KiB, as built: the header and, but for long records, all of them, with the points that lie there, by the request with which every file is opened; a file whose first 64 KiB are the same and whose later points are others, one that was classified again in place for example, goes on, with a warning when both the tag and the date are others; (b) the header and its records alone, which lets more of such files go on; (c) nothing: another tag of the same kind is the error, which would end runs over sound files behind a balancer; (d) as (a), with one warning for a file whose tag changed, which would say so for each balancer too. Recommendation: (a). Answered on 2026-12-24 (D229): (a) | Answered; built |
| OQ-188 | How many local files are open at once (IO-5). A process may open 256 files on macOS and 1,024 on most Linux systems, connections and outputs included. Options: (a) 96, and no more than the system gave once it refused one, as built: it leaves 160 of the 256, 64 for the connections of IO-6 and 96 for the outputs, the spill files and the libraries; a chunk over 2,000 files opens files again, which made a read of 4 KiB take 6 µs in place of 2 on one thread; (b) a number from the limit that the process has, such as a quarter of it: more files stay open on Linux, and the limit has to be asked through `libc`, for which `lasr-io` has no place (QR-15), so the engine would give it; (c) the program raises its soft limit to the hard one when it starts, in the `platform` module, as some programs do: it helps the outputs and the connections too, which no number here bounds, but a process that uses the library must not have its limits changed for it, and programs that it starts inherit the limit. Recommended: (a), and (c) for the program alone, in P2a-8b. Answered on 2026-12-24 (D230): (a) | Answered; built, the limit of the program too |
| OQ-189 | The number of a file on file systems that do not keep one. A file that is opened again must have the device and the number that it had (IO-5). Linux makes up the numbers of files on FAT and exFAT, and so do some network and user-space file systems, and may give a file another one once it has forgotten it: a sound file on such a disk would then be an error in a run over more than 96 files. This was not seen in a run, nor could it be tried here. Options: (a) an error, as built; (b) another number is accepted where the length, the time of modification and the time of creation, which Linux and macOS give for most file systems, are all the same: a file put in the place of another with all three the same would be read without a word, as on Windows now. Recommended: (a) until such an error is seen, then (b): the error ends the run and names the file, so no result is wrong. Answered on 2026-12-24 (D231): (a) | Answered; built |
| OQ-190 | A local file that is written to while a run reads it. As first built it was noticed when the file was closed in between and opened again, so in runs over more than 96 files, and otherwise only when it shrank (IO-1, IO-5); the bytes read may then be of two states of the file. Options: (a) as first built; (b) every read asks the open file for its length and its time of modification after its bytes, one call of the system more for each, which made a read of 4 KiB take 1.5 µs in place of 0.8 on one thread and 3.5 in place of 2.2 on 32, one of 512 KiB on 32 threads no longer than it varies, and the headers of a catalog of 10,000 files 216 ms in place of 205; (c) they are asked when a file is closed for another and when its source is dropped: one call for each opening, but the error comes after the points were used, and a dropped source has nobody to tell. Built: (b), so that whether a change is noticed does not depend on how many files are open. Answered on 2026-12-24 (D232): (b) | Answered; built |
| OQ-191 | Chunks that start together before anything is known of a source with a wrong and possible box. The first chunk that shows that the estimates fall short corrects those of the chunks that have not started; the ones that run beside it were let in by the wrong estimate, up to two for each thread, and together may exceed the budget. Options: (a) nothing: such a box is rare, and the run says in its report how many points lie outside the boxes; (b) the first chunk of each source runs alone until it has kept its points, which costs every run some time. Recommendation: (a), as built. Answered on 2026-12-24 (D240): (c) | Answered; built by P2a-4i |
| OQ-192 | A run by file with a buffer decodes the pieces of each neighbour once more, or several times, before their boxes are known: on the 4 benchmark tiles with 20 m, 402 million points are decoded for the 196 million that the tiles hold. Options: (a) as it is, and P2a-4h measures it; (b) such chunks share units too, which holds the strips in memory from the first chunk that decodes them to the last neighbour, a long way apart in a catalog of many files; (c) a first look at the X and Y of each file, for the boxes. Recommendation: (a), as built and as OQ-9 has it. Answered on 2026-12-24 (D241): (a) | Answered; built |
| OQ-193 | How many chunks run at once (D214: two for each thread). Measured once each on a busy machine, 8 threads, the 4 benchmark tiles streaming by a grid of 250 m with 10 m of buffer: 33.4 s with 8 chunks, 25.8 s with 16, 21.0 s with 32. More chunks at once take the points that wait for them sooner, so that fewer units are decoded again: 7,200, 6,515 and 5,387. The peak rises from 392 to 438 MiB. Options: (a) two, until P2a-4h measures it on a quiet machine, with the memory for shared points beside it; (b) four now. Recommendation: (a), as built. Answered on 2026-12-24 (D242): (a) | Answered; built |
| OQ-199 | What a `write_las` to one file for the run does when no chunk gives it a point. lasR writes a file of 0 points when the condition of the stage leaves none, and none when the reader keeps none (V254). Options: (a) a file of 0 points for both, as built: it has the header and the CRS, and a file of an earlier run does not stay under the name as if it were the result; (b) as lasR; (c) no file, as by chunk (V35), with a warning. Recommendation: (a). Answered on 2026-12-24 (D237): (a) | Answered; built |
| OQ-200 | How the points of small chunks are compressed in one LAZ file. A run of points that is compressed on its own ends with its chunk, so that a run of the engine that fails a chunk can take it back (D212) and every thread works alone. The four `bcts` files, 2,834,350 points, take 12.35 MB from 4 chunks, 12.89 MB from 110 and 15.33 MB from 1,024, of 2,800 points each. Options: (a) as built; (b) the last points of a chunk wait for the first of the next: files as small as from large chunks, for a copy of those points and work under the lock of the output. Recommendation: (a), with a word in the manual that `chunk` costs size. Answered on 2026-12-24 (D238): (a) | Answered; built |
| OQ-201 | How a user writes one file of sources whose first has a scale too fine for the others (DM-14). The error says to name a source of a coarser scale first, or to write one file per source: no key of `write_las` states a scale, and lasR has none. Options: (a) as built; (b) a key `scale` of `write_las`, and one for the offset, of which bit-exact copies and stages that read the coordinates would have to be thought through, since the points of a chunk are read in the scale (DM-14). Recommendation: (a) until somebody asks: another order does it. Answered on 2026-12-24 (D239): (a) | Answered; built |
| OQ-205 | What `--threads` says beyond the threads available. EN-6 caps what the pipeline asks for, in silence as lasR does, and lets the command line take precedence without saying whether it is capped. Options: (a) the rules of `ncores`: 0 is every thread available and no more than these are used, with a warning, since a user who typed the number should know, as built; (b) as many threads as asked, which only costs memory for work that is all computation. Recommendation: (a). Answered on 2026-12-24 (D233): (a) | Answered; built |
| OQ-206 | In which form `lasr plan` prints. EN-17 names what it prints and no form. Options: (a) as `lasr info`: text for a person, whose layout is not specified, and with `--json` an object that is, as built; the text lists 20 chunks and counts the others, the JSON has all of up to a million; (b) JSON alone, as `lasr run`. Recommendation: (a). Answered on 2026-12-24 (D234): (a) | Answered; built |
| OQ-207 | The exit status of `lasr plan` for an error that shows only while the units of a chunk are listed, such as a page of a hierarchy that is gone; a run meets it after its start, which gives 1. Options: (a) 2, since for `lasr plan` this is plan time, and with `--keep-going` 1, with the chunk named and the plan of the others printed, as built; (b) 1 in both cases, as the run. Recommendation: (a). Answered on 2026-12-24 (D235): (a) | Answered; built |
| OQ-208 | Limits for `--memory` and `--io-concurrency`, for which section 9 has none. Options: (a) `1M` at least, for less holds no unit of a real file and is most often a number without its suffix (`--memory 16`), and 1,024 requests at most, since each has a thread; a budget beyond the memory of the machine is taken with a warning, as built; (b) every number from 1. Recommendation: (a). Answered on 2026-12-24 (D236): (a) | Answered; built |
| OQ-211 | The files of `--result` and `--report` and the 100 of the `progress_file` (EN-48, D207 speaks of the files of the run). Options: (a) both are written before 100, and 100 does not come when one cannot be written, so that who waits for it finds them, or waits for the end of the process as after any error; (b) 100 comes after the outputs of the stages, and the two follow. Recommendation: (a), as built. Answered on 2026-12-24 (D244): (a) | Answered; built |
| OQ-212 | A chunk of a pipeline with two stages that write a file for each chunk, when the first has given its file its name and the second cannot. The chunk has failed (EN-44), the result lists none of its files, and the first file is there, whole. All stages of the chunk end before the first file gets its name, so that only the renaming itself can fail. Merged files at the end of a run are in the same place. Options: (a) so, as built; (b) the first file is removed again, but the file that it replaced is gone. Recommendation: (a). Answered on 2026-12-24 (D245): (a) | Answered; built |
| OQ-213 | The bytes read from local files in the report (EN-49), beside those that the plan expected. Nobody counts them: `null` stands there unless every source is remote. Options: (a) `null`, as built; (b) `LocalFile` counts the bytes of its reads, a counter that all threads write to with every read. Recommendation: (a), and (b) if P2a-4h finds a use for the number. Answered on 2026-12-24 (D246): (a) | Answered; built |
| OQ-219 | The numbers of D214 and D242 after P2a-4h: the chunks at once, two for each thread, and the memory for points that wait, 256 MiB or an eighth of the budget. More chunks take their points sooner, more memory keeps more of them. Options: (a) as they are; (b) four chunks for each thread; (c) an eighth of the budget without the bound of 256 MiB. Trials on a busy machine say nothing certain: of the four tiles by a grid of 250 m, streaming with 4 threads, 4,500 units were decoded with 8 chunks at once and 5,235 with 16, for 3,919 that the tiles hold, in 177 and 201 s of CPU time (once each). Recommendation: (a) until the measurement of record, whose part `most` compares them (`docs/benchmarks.md`) | Open; to be measured |
| OQ-220 | When a job looks at X and Y before it decodes a piece whose box is not known (IO-49). A look costs 40 to 47 % of all attributes, and 67 to 71 % of X, Y, Z and the classification. Options: (a) when the chunks that the piece is decoded for take less than 0.4 of the area of the file, and once the looks in vain outnumber the others by four only at every eighth piece, as built: a query of 2 % of a tile took 18 s of CPU time in place of 28, and where no look spares anything a query took 6 to 7 % more with all attributes and 12 to 13 % more with the few, in place of 36 to 41 % and 68 to 69 % without the stop; where about half of the looks spare a piece it goes on, which with the few attributes can cost some 20 % more; (b) bounds that follow from the attributes that are read, which avoids that and needs the cost of each; (c) no look: squares of 20 m with a budget of 1 GiB decoded 10,281 units in place of 6,458 and 4,743 looks, in 469 s of CPU time in place of 403, side by side. Recommendation: (a). Answered on 2026-12-24 (D298): (a) | Answered; built |
| OQ-221 | How many units of a chunk that is beyond the budget are in work at once (EN-25, EN-26). Options: (a) as many as take an eighth of what the rest of the chunk takes, as built: such a chunk holds its points whatever it does, and with one unit after the other 10 million points took 7.8 s on 4 threads in place of 2.4, with the same peak of 630 MiB; (b) one, which keeps the excess the smallest. A chunk that fits with one unit alone still decodes one at a time, so that it stays in the budget. Recommendation: (a). Answered on 2026-12-24 (D299): (a) | Answered; built |
| OQ-222 | How many sources a window of the plan has (IO-50): 128. Chunks of two windows share nothing, so a catalog whose rows are longer than that decodes the files at both sides more than once: 10,000 files of 1,000 points in rows of 100, with a buffer, are decoded 3.1 times each, 1.6 times with 512 sources and 1.1 with 2,048. The CPU time of that run did not change, 10 s with each. The hierarchies of as many COPC files would be held at once. Options: (a) 128, as built; (b) 1,024, now that open files are bounded (IO-5). Recommendation: (a) until a catalog of many large files is measured, whose strips along a row may not fit what waits in any case. Answered on 2026-12-24 (D300): (a) | Answered; built |
| OQ-223 | Whether runs by file with a buffer share the units of neighbours, which D241 left until it was measured. Options: (a) they share within the bound of IO-50, as built: the strips that wait take no more than 256 MiB, the last ones go first, and a look at X and Y (OQ-220) spares most pieces of those that went; on the four tiles with 20 m, 4 threads, a streaming run decoded 3,919 units in place of 4,992, in 152 s of CPU time in place of 180, and a loaded one 4,094 and 2,855 looks in place of 7,208, in 192 to 207 s in place of 260 (busy machine); the 256 MiB are reserved from the budget of such runs; (b) each chunk decodes its neighbours, as before. Recommendation: (a). Answered on 2026-12-24 (D301): (a) | Answered; built |
| OQ-224 | The unit that `info` prints without a CRS, or with one that gives no unit of length, as a geographic one. lasR prints `m` for each (V276). Options: (a) `units`: the file does not say, and an area in square degrees is none in square metres; (b) `m`, as lasR, whose text most tiles without a CRS would then match. Recommendation: (a), as built. Answered on 2026-12-24 (D280): (a) | Answered; built |
| OQ-225 | The header of the first file of a VPC cannot be read, the VPC declares no CRS for it, and no chunk of the run reads the file (DM-39). EN-44 is about chunks, and `--allow-missing` about read units (IO-17): neither covers it. Options: (a) an error when the run is planned, with either option too, as for the header of any file that is read, unless a `set_crs` before all stages that use the CRS gives another; (b) a warning, and no CRS in the results and the files, which a program that reads them may not notice. Recommendation: (a), as built. Answered on 2026-12-24 (D293): (a) | Answered; built |
| OQ-226 | What `info` prints for the chunks of a grid or of a query. lasR prints the box of the chunk with a count of the whole files (V277). Options: (a) the source for each chunk, so that the chunks of a file print the same text; (b) the box of the chunk as the extent, with no count or density, since neither is known before the points are read; (c) one text for each source of the run, not for each chunk. Recommendation: (a), as built: ST-2 describes the source, each chunk has its text as in lasR, and every number is right. Answered on 2026-12-24 (D294): (a) | Answered; built |
| OQ-229 | The exit status when the file of the result, the report, the log, the progress or the profile cannot be made, or the directory of an output takes no file. EN-48 says that it fails the run before reading, and CL-1 gives 2 for every refusal at plan time. Options: (a) 1: the pipeline and the command line are right, and the same command may do another time, on a disk that has room, as built; (b) 2, as for everything found before the first point. Recommendation: (a). Answered on 2026-12-24 (D247): (a) | Answered; built |
| OQ-230 | What a signal does while the result waits for whoever reads standard output. EN-45 says that a signal after the last chunk changes nothing in the status, but a reader that never reads would then hold the program until a second Ctrl-C, and `SIGTERM` would do nothing. Options: (a) it ends the program at once with the status of the signal: every file is written by then, and the result on standard output is not whole, as built; (b) it is ignored, but for a second Ctrl-C. Recommendation: (a). Answered on 2026-12-24 (D248): (a) | Answered; built |
| OQ-234 | In what order the points of a COPC file are written. The engine reads its nodes by their keys, as FX-16 (D24) asks for `head n`; lasR reads and writes them as they lie in the file. Options: (a) by the keys, as built, for every run: one reading order, the same for COPC and EPT, whichever program wrote the file; (b) in the order of the file as lasR, with FX-16 changed for COPC, so that `head n` of a COPC file and of its EPT twin keep other points; (c) in the order of the file, but for runs with `head n`, so that a filter changes the order of the output. Recommendation: (a), with V283. Answered on 2026-12-24 (D296): (a) | Answered; built |
| OQ-235 | Which chunk is refused for a tile of an EPT dataset whose GPS times are of another encoding than those of the dataset (D137). Only the header of the tile says it, so it is found in the middle of the run. Options: (a) every chunk that gives the file a point and for which the reader kept a point of such a tile, as built, also when a stage before `write_las` dropped all points of the tile; (b) only when a point of the tile is written: the source of each point would have to go with it through every stage. Recommendation: (a): it refuses too much only where a stage drops a whole tile, the error says what to do, and `gps_time_type` writes the file. Answered on 2026-12-24 (D297): (a) | Answered; built |
| OQ-239 | The memory of the store of a merged raster (IO-57), for which the specification has no number. Options: (a) 256 MiB at most for each raster, and a quarter of the budget for all those of a run, at least 2 MiB each, as built (`store_memory`): 8,192 × 8,192 cells of a metric that does not stream, or twice as many of `max`, `min` or `count`, need no scratch file with a budget of 1 GiB or more; (b) a share of the budget without the upper limit: fewer scratch files on large machines, and less for the chunks; (c) an option of the user. Recommendation: (a). Answered on 2026-12-24 (D267): (a) | Answered; built |
| OQ-240 | A point on the outer edge of a raster that the rounding of the grid leaves outside (V287). Options: (a) it is in the last row or column when it lies less than 1e-6 of a cell beyond the edge, as built: a chunked and an unchunked run agree and no point is lost, and such cells differ from lasR's; (b) as lasR: the point is in no cell. Recommendation: (a). Answered on 2026-12-24 (D268): (a) | Answered; built |
| OQ-241 | A chunk that fails with `--keep-going` after some of its batches were merged into a raster (EN-44, IO-57). The store cannot take them back. Options: (a) the patches of a chunk that streams are gathered and merged once, when nothing of the chunk can fail any more, so that a failed chunk leaves nothing, as in the files of points; it takes the memory of the cells that the chunk wrote, 4 bytes for each and band; (b) batches are merged as they come, and the report names the chunk whose part of the raster is incomplete. The store takes both. Recommendation: (a). Answered on 2026-12-24 (D269): (a) with `--keep-going`, (b) without | Answered; built |
| OQ-244 | How the bands of a raster lie in its file. lasR has them side by side, in tiles of 256 × 256 cells (V291). Options: (a) each band in tiles of its own, as built: a program that shows or reads one band of many reads its tiles alone, a tile of no-data in one band is left out of it, and what a tile takes in memory does not grow with the bands; (b) side by side: a program that wants every band of a few cells reads fewer tiles. Recommendation: (a). Answered on 2026-12-24 (D275): (a) | Answered; built |
| OQ-245 | What else lies beside a raster that is replaced. IO-56 removes `<name>.tif.aux.xml`. Overviews (`.ovr`) and masks (`.msk`) made for the old raster with another program are taken by GDAL for those of the new one, so that a map shows the old raster when zoomed out; GDAL deletes them when it creates a raster, and so does lasR (V293). Options: (a) the `.aux.xml` alone, since no requirement names the others; (b) the three, as lasR. Recommendation: (b). Answered on 2026-12-24 (D276): (b) | Answered; built |
| OQ-246 | GeoTIFF keys of a LAS file that do harm in a raster. IO-56 said that they are copied as they are. Key 1025 with the value 2 (`PixelIsPoint`), which says nothing of points, moves the raster by half a cell in GDAL; keys that are damaged in one place make GDAL ignore them all (both run in the reference image). Options: (a) write 1 for key 1025, and for damaged keys the code, when they hold one, else nothing with a warning, as built; (b) copy them all the same. Recommendation: (a). Answered on 2026-12-24 (D277): (a) | Answered; built |
| OQ-247 | The vertical CRS of keys that are copied. LAS files hold keys of revision 1.0, also with key 4096 (the `bcts` tiles: 3005 and 5713). GDAL 3.8 then shows the horizontal CRS alone, unless `GTIFF_REPORT_COMPD_CS=YES` is set; with revision 1.1 it shows both (run in the reference image). Options: (a) copy the revision as it is, as IO-56 said; (b) write 1.1 when key 4096 holds a code, all else copied, as for the second form of IO-56. Recommendation: (b). Answered on 2026-12-24 (D278): (b), but for the codes of GeoTIFF 1.0 (5101 to 5106, 5109 to 5112 and 5171), with which GDAL finds no vertical CRS in keys of revision 1.1, asked for it or not, and with revision 1.0 the CRS of today when asked (each code from 1 to 32766 run in the reference image) | Answered; built |
| OQ-248 | The level of Deflate for rasters, which decides their size and most of the time to write them. Measured once with `miniz_oxide` 0.9.1 on a busy machine, one thread, a tile of 512 × 512: the 1 m raster of the `bcts` tiles 27 ms and 275 KB at level 1, 78 ms and 264 KB at level 6; five metrics at 5 m, 7 ms and 194 KB, 21 ms and 158 KB. Options: (a) 6, GDAL's default, as built; (b) 1: a third of the time, 4 to 50 % more bytes. Recommendation: (a), as a raster is small beside the points it is made from; P2b-4 measures the whole run. Answered on 2026-12-24 (D279): (a) | Answered; built |
| OQ-249 | Which of several points at one place, equal in x and y, a triangulation keeps. lasR's noise decides (V296). On 200 by 200 m of a benchmark tile 2,529 places hold first returns of several heights, up to 41 m apart; of its 523,664 ground points two share a place, at one height. Options: (a) the highest, then the first: what `max` gives, and right for canopy models, the one use where it matters; (b) the lowest, then the first: safer for a DTM whose ground class holds errors; (c) the mean: a height that no point has. Recommendation: (a). Answered on 2026-12-24 (D249): (a) | Answered; to be built by P3b-1 and P3b-2 |
| OQ-250 | The value of a point that no triangle holds, or whose cell of a raster has no data, in `transform_with`. lasR takes the nearest vertex, or the nearest cell with a value, among those of the chunk, however far. Options: (a) as lasR, with a warning that counts the points whose nearest one is farther away than the buffer, since another chunk could have given another (ST-11 has the exact rule, which replaced this one); (b) no value, so that `-` deletes the points outside the hull of the ground, at the edge of every survey. Recommendation: (a). Answered on 2026-12-24 (D250): (a) | Answered; to be built by P3b-5 |
| OQ-251 | What may follow a `transform_with` a matrix. lasR gives the chunk the box of its turned corners, on which later stages make their rasters. The chunks of a run then overlap, and no grid of the run is known before all points are turned. Options: (a) a point belongs to the chunk that owned it before; stages of points follow freely, for a rotation about the vertical keeps distances (ST-14 has what holds for other matrices); a stage that makes or reads a raster after it is an error at plan time unless the run has one chunk, and then the turned coordinates give the cells, on a grid over their box; (b) as lasR; (c) every stage that needs a buffer is refused too. Recommendation: (a). Answered on 2026-12-24 (D251): (a) | Answered; to be built by P3a-2 |
| OQ-252 | A chunk whose buffer is too small for its triangles (V302). Whether a triangle is that of the whole can be told: its circle lies in the region that was read. Options: (a) the need stays 20, as in lasR, and a warning counts the cells and points that took a value from a triangle that is not sure and names the option `buffer` (ST-11 has the rule, which also covers places that no triangle holds); (b) the chunk is read again with a larger buffer until all are sure, which at the edge of a survey or of a lake never ends without a limit; (c) no word, as lasR. Recommendation: (a). Answered on 2026-12-24 (D252): (a) | Answered; to be built by P3b-4 and P3b-5 |
| OQ-253 | The needs 20, 2, 10 and 30 of ST-10 when the coordinates are feet. They are numbers without a unit in lasR, so that a buffer of 20 is 6 m there. Options: (a) as lasR; (b) metres, converted when the CRS names another unit: 65.6 feet; more is read, and results at chunk edges come closer to those of the whole. Recommendation: (b), since the numbers were chosen for metres, and V302 shows what a small buffer costs. Answered on 2026-12-24 (D253): (b) | Answered; to be built by P3a-2 |
| OQ-254 | The mean and deviation of the distances in `classify_with_sor`. lasR takes them over each chunk with its buffer, so that the threshold changes from chunk to chunk: in chunks of 100 m, 21 of the 73,403 points of `Topography.las` differ from the whole. Options: (a) as lasR, added in the order of the points, so that threads change nothing; (b) over the run, which needs a second pass over all points. Recommendation: (a). Answered on 2026-12-24 (D254): (a) | Answered; to be built by P3c-2 |
| OQ-255 | Which result of `classify_with_csf` is reproduced, since lasR's depends on the threads (V299). Options: (a) that of one thread, bit for bit, on many threads by a wavefront: two particles share a neighbour only within 4 rows and 4 columns, so a row may work on column x once those before it have passed x + 4; (b) a colouring of the grid, simpler and perhaps faster, with classes of its own, comparable only within a tolerance; (c) one thread only. The speed of (a) is not measured. Recommendation: (a), with (c) as the reference of its tests. Answered on 2026-12-24 (D255): (a) | Answered; to be built by P3c-3a |
| OQ-256 | `classify_with_csf` in chunks. The cloth starts at the lowest point of the chunk with its buffer, and its grid at the corner of their box, so that every chunk has another cloth: in chunks of 100 m, 3,269 of the 73,403 points of `Topography.las` get another class than in one. A user sees points along a chunk edge, and anywhere in the chunk where the cloth lies close to the threshold, that are ground on one side and not on the other. Options: (a) as lasR; (b) the grid on multiples of the resolution, and a start that the run fixes: neighbouring cloths then have the same particles, but no result is lasR's. Recommendation: (a) for version 1. Answered on 2026-12-24 (D256): (a) | Answered; built by P3c-3c, and raised again as OQ-287 |
| OQ-257 | The random numbers of `classify_with_ptd`: the places of the virtual points around a chunk (`mt19937` with seed 42) and the planes tried for outliers (seeded with the number of the vertex), both through distributions of the C++ library. They are not seeded by time, so EN-41 need not apply. Options: (a) the generator and the two distributions of libstdc++ written anew, a page of code, so that classes can be compared point by point; (b) SplitMix64 as in EN-41, and a tolerance for the difference. In both, results depend on the chunk: in chunks of 100 m 1,221 of the 73,403 points of `Topography.las` differ from the whole. `spacing` is a length: lasR squares it before it compares it with squared lengths, so 0.25 means edges of 0.25 (triangles with an edge of 0.42 got ground, 3,583 points, at 0.25 and none at 0.5; run in the reference image). Recommendation: (a). Answered on 2026-12-24 (D257): (a) | Answered; to be built by P3c-3b |
| OQ-258 | A raster file whose cells do not lie on multiples of its resolution (V298). Options: (a) it keeps its own grid: a point is looked up in the cell of the file that holds it, and a stage that makes a raster out of it, `focal` or `pit_fill`, is an error at plan time in version 1, since a run has one grid (DM-26 to DM-28); (b) it is resampled to the grid of the run, with values that the file does not have; (c) an error. Recommendation: (a). Answered on 2026-12-24 (D258): (a) | Answered; built; `focal` and `pit_fill`, which P3b-6 builds, are refused by the kind of their product |
| OQ-259 | The radius of `classify_with_ipf`, and of the other stages that look for neighbours within one. lasR looks as far as its square root (V305). Options: (a) the radius that the user gives, as lasR documents it: other points are classed than by lasR, but for a radius of 1, its default; (b) the square root, as lasR does. Recommendation: (a). The index takes a true radius, and a stage can give it either. Answered on 2026-12-24 (D288): (a) | Answered; built |
| OQ-260 | On which numbers distances between points are computed. Options: (a) on the stored integers, in steps of the finest scale: exact for the scales that files have, the same wherever the cloud lies, and ties are ties; a distance differs from lasR's in its last digits, by up to some 10⁻⁹ m; as built; (b) on coordinates in `f64`, as lasR: the same digits, and rounding decides ties and what is at a radius (V306). Recommendation: (a). Answered on 2026-12-24 (D289): (a) | Answered; built |
| OQ-261 | Whether a point at the radius itself is within it. Options: (a) no, as lasR's circle and nanoflann have it, as built; with SX-2 this holds exactly, where lasR's rounding lets some in; (b) yes, as lasR's class `Sphere`, which no search uses, and as its boxes and triangles. Recommendation: (a). Answered on 2026-12-24 (D290): (a) | Answered; built |
| OQ-264 | The heights beside cells without data in `pit_fill`. lasR takes them for spikes, fills them from cells without data, and so removes them along the edge of the data and around each larger gap. With a `dil_radius` of 0 that is a line of cells: 557 of 8,072 cells of `MixedConifer.las`, `max` at 1 m, and 5,655 of 23,156 at 0.5 m, where 5,971 empty ones are filled. The growth takes more: at 1 m 1,986 cells with a `dil_radius` of 1 and 4,761 with 2, more than half. A triangulated surface has no gaps and loses its edge too: of its 8,099 cells 561, 2,609 and 4,861 (all run in the reference image with a buffer of 60 m, V311). Options: (a) as lasR, as built; (b) cells without data are left out of the means, so that the heights there are changed and not lost; (c) as (b), and a Laplacian that has a cell without data around a height that is there finds nothing, so that they stay. Recommendation: (a) for version 1, since the exit of phase 3 compares its surfaces with lasR's; the documentation of the stage warns of the loss, above all at `dil_radius`, and (c) could come later as a parameter. Answered on 2026-12-24 (D261): (a) | Answered; built |
| OQ-265 | Which results of `pit_fill` are no data. lasR takes what is below the lowest height of the chunk (V310). Options: (a) what was made of a cell without data, as built: it differs from lasR only where that rule fails, in 141 cells of four of the 27 cases of `tests/golden/raster_filters`, and does not depend on the chunk; (b) as lasR, whose holes in flat ground and dependence on chunks no buffer removes. Recommendation: (a). Answered on 2026-12-24 (D262): (a) | Answered; built |
| OQ-266 | The cells exactly on the circle of a `focal` window. lasR squares and rounds to `f32`, which leaves out the four cells at 0.7 m of a `size` of 1.4 at 0.1 m, and takes those at 0.3 m of one of 0.6 (computed from its code, and `tests/golden/raster_filters`). Options: (a) as lasR, as built, so that every window but those of V295 is lasR's; (b) a tolerance of 10⁻⁶ of a cell, as DM-29 has, so that they always count: of 1,464 pairs of a common resolution and a `size` of an even number of its cells, the windows of 248 grow. Recommendation: (a). Answered on 2026-12-24 (D263): (a) | Answered; built |
| OQ-267 | Sizes for `pit_fill` that lasR takes and that make no sense, or make it read beyond its memory (V312). Options: (a) even ones are taken, with a window that goes a cell farther to the south and east, as in lasR, and left out where it leaves the raster; 0 and less are errors, as built; (b) even ones are errors too: the result is shifted by half a cell, but a pipeline that runs in lasR stops. Recommendation: (a). Answered on 2026-12-24 (D264): (a) | Answered; built |
| OQ-268 | Values of a raster that no metric of heights gives. NaN is no data in both filters; lasR's `focal` counts it, with a result that depends on its place for `median`, `min` and `max`. Options for infinities: (a) `focal` keeps them, as lasR, and a result that is not a number is no data; `pit_fill`, whose means they spoil, takes them for no data, as built (in lasR one of −∞ leaves −99,999 in the result, read in the code); (b) no data in both. Recommendation: (a). Answered on 2026-12-24 (D265): (a) | Answered; built |
| OQ-269 | The cell of a point on the outer east or south line of the data in `filter_grid` and `sampling_pixel`. (a) As built: a cell of its own, beyond the line, whatever else is read. (b) As lasR and DM-29 have it for a raster: the last cell before the line, the line being that of the grid of the run, never that of a chunk; the stage then needs that grid, and a rule for the points beyond it (DM-24). With (a) a tile whose south edge is on a line keeps up to one point more for each column than lasR, and than the merged raster of the same size has cells there. Recommendation: (a). Answered on 2026-12-24 (D270): (a) | Answered; built |
| OQ-270 | The random order of the sampling stages. The seeds: (a) one for the run, the order being made from the coordinates of the points, so that all chunks agree on a voxel they share (FX-18), and EN-41 says so for these stages; (b) as EN-41 says now, one for each chunk: a voxel across an edge then keeps no, one or several points (V315). What `shuffle_size` means: (i) as built: 0 is the order of the cloud and any other number a random order of all points; (ii) random within pieces of that many points, as in lasR, which keeps points from the start of the file more often and makes the order depend on the chunk. Its default when the key is absent is 10,000 in lasR, whose R functions write 0 for `sampling_poisson` and the largest number for the others. The coordinates are those of the source where the engine has them, since those converted (DM-14) can differ between chunks. Recommendation: (a) and (i). Answered on 2026-12-24 (D271): (a) | Answered; to be built |
| OQ-271 | The buffer of `sampling_poisson`. Measured on `Topography.las` in chunks of 47 m at 5 m, points that differ from those of one chunk, of 3,738 kept: in a random order with one seed 889 without a buffer, 126 with one of 1 distance, 4 with 2, none with 3, 5 and 8; at 2 m, of 21,587: 1,027, 57, 3 and none. With a seed for each chunk 6,830, and some 200 points too near to another, whatever the buffer. In the order of the cloud it settles slowly or not at all: with 8 distances 4,864 points still differ at 5 m, where 4,669 are kept, and 198 are too near to another; at 2 m 248 differ, of 23,780. Options: (a) 1 distance, as in lasR; (b) 5 distances in a random order, with (a) of OQ-270, and 1 in the order of the cloud; (c) refuse the order of the cloud for a run in several chunks. Recommendation: (b), and a warning for a run in several chunks in the order of the cloud, which R's `sampling_poisson` asks for. Answered on 2026-12-24 (D272): (b) | Answered; the warning with the stage |
| OQ-272 | What `filter_grid` does with the points that its filter leaves out: (a) they stay, as in the sampling stages, and as lasR's manual says of every filter; (b) they go, as in lasR at the reference commit. Settled on 2026-12-24 with the review of the plan of the terrain stages: (b), in FX-19 and EN-29 | Answered |
| OQ-273 | The side of the cells of `sort`. Settled on 2026-12-24 with the review of the plan of the terrain stages: 50 m converted to the unit of the CRS, 164.04 feet (FX-22, V316). Left open: a geographic CRS, whose unit is an angle: (a) 50 m along the equator, 0.00045 degrees; (b) 50 degrees, as lasR, which sorts nothing; and a cloud without a CRS or with an unknown unit: (i) metres are assumed; (ii) an error. It changes the order of the points and nothing else. Recommendation: (a) and (i). Answered on 2026-12-24 (D274): (a) | Answered; built |
| OQ-274 | Which triangles points on one circle get (AL-1). On a square of a grid it is the choice between the two diagonals, and with other heights it gives another surface. Options: (a) by the coordinates, the first point by X and then Y being joined to the others, as built: all squares of a grid are cut the same way, and a chunk agrees with its neighbour; (b) by the heights, for example the diagonal between the two whose heights differ least: a ridge along the other direction is kept, but the rule must be shown to fit together on circles of five points and more, and the triangulation is no longer that of the places alone; (c) at random, as lasR. Recommendation: (a). Answered on 2026-12-24 (D281): (a) | Answered; built |
| OQ-275 | Points whose scales of X and Y differ (AL-1). Options: (a) the test of the circle takes the ratio of the scales rounded to 22 binary digits, which is exact for all decimal scales in use, and refuses a ratio of 2²² or more, as built; (b) an error for every pair of scales that differ; (c) the circles of the stored numbers, which are ellipses on the ground. Recommendation: (a). Answered on 2026-12-24 (D282): (a) | Answered; built |
| OQ-276 | What a stage does with a triangle over its own cells or points that is not sure (AL-3): beside a lake or a gap wider than the buffer, 20 m in lasR, the chunk beside it can draw other triangles, and a raster has a step there. lasR says nothing. Options: (a) the triangle is used, and one warning for the run counts the chunks and names the option `buffer`; (b) no value, which leaves holes where lasR has none; (c) the chunk reads more until all are sure, whose cost has no bound. Recommendation: (a). Answered on 2026-12-24 (D283): (a) | Answered; the warning with the stages |
| OQ-279 | A point on the side between a frozen triangle and one that is not (AL-7). Options: (a) it is refused, as in the frozen triangle, as built; (b) it splits both, as lasR does when it finds the other triangle first (V321), and both halves of the frozen one stay frozen; (c) as lasR, whichever is found first. With (a) the point is lost for the triangle beyond too, which for points of a survey is rare and for gridded ones is not. Recommendation: (a). Answered on 2026-12-24 (D284): (a) | Answered; built |
| OQ-280 | The outer square of the incremental triangulation (AL-6). Options: (a) at the ends of the numbers that can be stored, as built: the triangles depend on the points alone, but a cloud whose X and Y are both stored as numbers near ±2³¹ loses more slivers along its hull, and a point on the last step is refused, which the stage reports; (b) around the box of the points, as lasR: the box is a part of the result, and points in the whole range of the numbers do not fit; (c) corners at infinity, which loses no sliver, with a test of its own for every triangle along the hull. Recommendation: (a). Answered on 2026-12-24 (D285): (a) | Answered; built |
| OQ-281 | The order of points at one height, where the order decides the result: `classify_with_ptd` and `spikefree` (AL-7). lasR leaves it open (V323). Options: (a) by the place in the cloud, so that the order of the points in the file is a part of the result, and that of the files of a chunk; (b) by X, then Y, then the place in the cloud: the surface is a function of the set of points, for one more comparison between equal heights. Recommendation: (b). Answered on 2026-12-24 (D286): (b) for `spikefree`, (a) in lasR's order for `classify_with_ptd`; for `spikefree` changed by D308 | Answered |
| OQ-284 | Parameters of `classify_with_csf` that lasR takes and that make no sense: a `time_step` below 0, which counts as its square, or 0, with which nothing falls, and a `class_threshold` below 0, with which nothing is ground. Options: (a) errors, as built, with a `class_threshold` of 0 taken; (b) as lasR. Recommendation: (a). Answered on 2026-12-24 (D311): (a) | Answered; built in the kernel |
| OQ-285 | A NaN or an infinity among the coordinates for `classify_with_csf`, which only a file with a damaged scale or offset can hold. lasR computes a place in the cloth from it that is not there (read in the code). Options: (a) an error that names the point, as built; (b) such points are not ground, and the cloth is laid on the others. Recommendation: (a): a cloud with such a point is damaged, and nothing else would say so. Answered on 2026-12-24 (D312): (a) | Answered; built in the kernel |
| OQ-286 | The marks that lasR's search for heights leaves on the cloth of `classify_with_csf`. A marked particle is not smoothed by `slope_smooth`, and stands for the first particle of a group beside it; which are marked depends on the empty rows and columns. It looks like a flag that was not put back. Without the marks the results for `Topography.las` and `MixedConifer.las` are the same to the bit, since only corners have them. Options: (a) as lasR, as built; (b) no marks: simpler, and other classes for clouds with empty rows and columns. Recommendation: (a), bit for bit being the measure. Answered on 2026-12-24 (D313): (a) | Answered; built |
| OQ-287 | Where the cloths of `classify_with_csf` hang in a run of several chunks. lasR's buffer of 5 × `cloth_resolution` does not make them agree, and no buffer does: in chunks of 100 m, 31,830 of 1,957,907 points of a square of 400 m of the benchmark tile get another class than in one chunk, half of them more than 10 m from an edge, and still 16,913 with a buffer of 40 m, for 2.9 times the points; of the 73,403 of `Topography.las` 3,269 and 2,643. The buffer is not the reason. Each cloth starts at the lowest point of its own chunk, so that it arrives with another speed, and has its particles elsewhere. With one height to start from and the particles on one grid, 273 and 281 points differ with lasR's buffer, 53 and 67 with 10 m, 0 and 6 with 40 m (measured, `docs/benchmarks.md`). Options: (a) as lasR, as built (D256); (b) in a run of several chunks the start and the grid go by the box that the catalog declares, with lasR's buffer: a run of one chunk stays lasR's to the bit, and one of several no longer gives lasR's classes, a deviation in `classify_csf_chunks`; (c) as (b), with a buffer of 10 m or 5 × `cloth_resolution`, whichever is larger, for 1.4 times the points in chunks of 100 m. Neither the start nor the grid is enough alone (1,610 and 2,946 of the 3,269). (b) needs these rules. The lowest height is that of the LAS headers, of a `proj:bbox` of 6 numbers or of `boundsConforming`, never of the cube of an EPT dataset, whose bottom may lie tens of kilometres too low. A cloth starts at that height or at the lowest point of its chunk, whichever is lower, so never on the wrong side. Where a source does not say, or an earlier stage may have changed Z, each cloth starts as in lasR, with a warning. The steps until a cloth meets a point are computed as one number and do not count as `iterations`, else a height that is far too low takes the ground from every point. The rules go by the run having several cloths, a chunk that EN-12 splits included. What stays: a height that is wrong does change classes, up to 13 % of the points of `Topography.las` and 1.5 % of the square, of all chunks alike, and so does a noise point or a lower tile elsewhere in the catalog, as they do in one chunk. Recommendation: (b) with these rules, for chunks that agree; it is no nearer to the ground that the files bring than (a). D256 was decided when option (b) of OQ-256 seemed to give up lasR's classes for a run of one chunk too, and without these figures. Until it is answered, (a). Answered on 2026-12-24 (D332): (a) | Answered; built |
| OQ-288 | A chunk of an octree source that EN-12 splits, for `classify_with_csf`. Above 8 million points the run cuts it without being asked, and with it the cloth, so that classes differ from those of lasR, which does not split. Options: (a) it is split, as built, which the memory of one chunk speaks for; (b) as (a), with a warning that names the stage; (c) the stage prevents the split, like `write_las` with a file per chunk, and a large file needs its memory at once. Recommendation: (a) when OQ-287 is answered with (b) or (c), else (b). Answered on 2026-12-24 (D333): (b) | Answered; built |
| OQ-289 | What `load_matrix` adds to the result of a run (EN-9). Every other element is an object with one key; lasR adds the bare matrix, an array of four rows of four numbers (`transform_matrix_translate`). Options: (a) as lasR; (b) an object, `{"load_matrix": …}`, as of the other stages; (c) nothing. Until it is answered, (a). Answered on 2026-12-24 (D303): (a) | Answered; to be built by P3a-2 |
| OQ-294 | D240 holds the chunks that keep the points of a source back until its first units are decoded, all but the one that decodes them. Whether also where there is room for all points that they decode. Options: (a) no: such a chunk cannot take the run beyond its budget, whatever the box, as built; 10,000 files of 1,000 points with a buffer, each a unit, took the same time as without the wait, 9 s on a busy machine, and one file or four by a grid too; (b) yes, to the letter: the same files took 72 s in place of 10, since each chunk waits for the units of the one before it, and by a grid 6.3 s in place of 3.5. Recommendation: (a). Answered on 2026-12-24 (D304): (a) | Answered; built |
| OQ-295 | How a file is judged that is in no order, but whose units each lie in less than half of what the first eight cover together, with a box that is too wide: such units are taken for those of a sorted file, whose other units lie elsewhere, and the box shows to be wrong only after more of them, one of N when it is N times too large. Chunks that start until then count too low. Options: (a) as built: what was let in is let in, what comes after counts right, and a chunk that keeps more than it was let in with still keeps others out (EN-24); (b) also decode X and Y of a few units spread over the file before others start, which costs each large file some units more, and a remote one a round trip. Recommendation: (a), until such a file is met. Answered on 2026-12-24 (D305): (a) | Answered; built |
| OQ-296 | What the allocator of the system keeps of freed memory beside the budget of a run (EN-22), as OQ-159 asked before it was measured. A run of 16 overlapping discs over a tile with a budget of 1 GiB took up to 1,337 MiB, 2,966 before chunks waited for the first units (D240); in runs that peaked at 908 to 1,273 MiB no more than 525 to 662 were allocated at once, and glibc kept the rest. With its thresholds for mmap and trim at 128 KiB such runs peaked at 654 to 975 MiB. That is preliminary, on a machine under a load of 46 to 146: the system time of a run rose from 0.1 to 2.2 s to between 0.5 and 4.9 s, which is 2 to 8 % of its CPU time; thresholds of 1 MiB cost half of that and of 4 MiB little, but of five runs with 8 threads the highest took 1,189 and 1,244 MiB. Options: (a) nothing: a run can go beyond its budget by such a part; (b) `lasr`, not the library, sets the thresholds of glibc when it starts; (c) it sets the number of arenas; (d) the engine has glibc give freed memory back (`malloc_trim`) when chunks end. Recommendation: none before (c) and (d) are measured too, and whether the excess grows with the budget or with the threads (QR-7). The number D326 is kept for the answer. Answered on 2026-12-24 (D326): (a) | Answered; no code |
| OQ-297 | NaN in a raster file whose no-data value is another number, or that has none (IO-59). lasR keeps the NaN, and a point there gets it as its value. Options: (a) it stays NaN, as in lasR, and as built; (b) it is no-data, so that a point there is treated as one outside the raster (D250). Recommendation: (a) for the reader, which gives what is in the file, and P3a-4 says what a stage does with a NaN. Answered on 2026-12-24 (D314): (a) | Answered; built |
| OQ-298 | A valid cell of exactly −9999 in a file whose no-data value is another. In memory every raster marks no-data by −9999, so that the cell becomes no-data, silently, as in lasR. Options: (a) as built; (b) an error or a warning. Recommendation: (a): heights and other measures do not reach it. Answered on 2026-12-24 (D315): (a) | Answered; built |
| OQ-299 | A raster whose CRS or place is only in a file beside it: `.aux.xml`, which `write_raster` itself writes for a CRS without an EPSG code (IO-56), or a world file. The first is read without a CRS, the second is refused. Options: (a) as built; (b) `lasr-io` reads the CRS from the `.aux.xml`, so that lasr-rs reads its own rasters whole. Recommendation: (b) when a stage compares the CRS of a raster with that of the points, which P3a-4 decides; else (a). Answered on 2026-12-24 (D316): (b) | Answered; built |
| OQ-302 | Where the cells of `spikefree` begin (AL-9, V339). Options: (a) at the corner of the box of each chunk, as lasR: with a `freeze_distance` of 0 a tenth of the cells changes with the cut of the run; (b) at multiples of their size: the same in every chunk, but no longer lasR's surface, even in one chunk; (c) at the corner of the box of the whole run, which the stage gives to every chunk: lasR's surface in one chunk, and the same in several. The kernel takes the corner, and without one does (a). Recommendation: (c). Answered on 2026-12-24 (D306): (c) | Answered; the kernel takes the box of the run (D325), the stage is P3b-6's |
| OQ-303 | The need of `spikefree` for points around a chunk, 2 m in lasR. In chunks of 100 m, of 327,184 cells of 0.5 m of `Topography.las`, 17,814 differ from the whole by more than 1 mm with a buffer of 2 m, 866 of them by more than 1 m; 10,915 and 141 with 5; 1,407 and 142 with 20; none with 160. Which cells are sure cannot be told as for a triangulation (AL-3), since what froze depends on points farther away. Options: (a) 2 m, as lasR; (b) 20 m, as `triangulate`; (c) 2 m and a warning in runs of several chunks. Recommendation: (b). Answered on 2026-12-24 (D307): (b) | Answered; to be built by P3b-6 |
| OQ-304 | How points of one height are ordered in `spikefree`, once more (D286). By X and then Y the surface is one of the set of points, but flat ground goes in as a sweep, whose time grows far faster than the points. The kernel puts such points in mixed where that cannot show, but not when one of them freezes a triangle, as water beside a canopy has it: then 1,000,000 points of one height, 100 to the square metre, take 22 s in place of 4. Options: (a) as decided and built; (b) by a number that mixes X and Y, the same for the same place: also a function of the set of points, without the special case, and 1.8 to 2.9 s for every such raster that was tried. On the square of `docs/benchmarks.md` 717 cells of 160,000 then differ from lasR in place of 732. Recommendation: (b). Answered on 2026-12-24 (D308): (b) | Answered; built |
| OQ-306 | How the classes of `classify_with_ptd` are compared with lasR's. The exit asks for all but 1 of 1,000 points, and of the outliers all but 1 of 100. The vertices of the triangulation, ground and outliers together, agree far better than that: 2 points of `Topography.las`, 2 of `MixedConifer.las`, 11 of `Megaplot.las` and 162 of the 1,601,917 of the square are vertices in one only. Which of them are outliers does not agree (V344): 540 of 1,269 on `Topography.las`, which is 7 of 1,000 points. On two of the clouds lasR built with another compiler is as far from itself. Options: (a) the limit of 1 in 1,000 holds for the vertices, and the outliers are compared on points of which none lies on a side, where they agree one by one, as `tests/golden/delaunay/ptd.txt` has it; (b) lasR's lists of triangles by cell and its order of turns are built again, which costs most of its time, 3 times that of lasr-rs, and still follows one build of lasR only; (c) the random planes are seeded from the coordinates of a point, so that no point elsewhere changes an outlier, and no outlier can be compared. Recommendation: (a); (c) is better for users, but gives up the comparison that D257 chose. Answered on 2026-12-24 (D320): (a) | Answered; built |
| OQ-307 | The 0.75 of `classify_with_ptd`: a vertex is an outlier when it stands out by more from the plane through those around it. lasR has the bare number, which cannot be set. In feet it is 0.23 m: with `Topography.las` in feet and every parameter converted, 9,832 points become outliers in place of 975, and 15,639 ground in place of 24,508; `MixedConifer.las` has 708 outliers in place of 63, `Megaplot.las` 1,870 in place of 335 (`docs/benchmarks.md`). Ground and outliers together are as many as before to 1 in 100. Options: (a) as lasR; (b) 0.75 m, converted by the unit of the heights as D253 converts the needs; (c) a parameter that lasR does not have. Recommendation: (b), since in feet a third of the ground of `Topography.las` is lost as noise, and in metres nothing changes. Until it is answered (a) is built. Answered on 2026-12-24 (D342): (b) | Answered |
| OQ-308 | `classify_with_ptd` on geographic coordinates. Distances and angles are then measured with X and Y in degrees and Z in metres, so that every triangle is almost upright and its classes mean nothing. lasR runs it without a word. Options: (a) as lasR; (b) a warning at plan time; (c) an error at plan time. Recommendation: (c), with `classify_with_csf` and the other stages that measure in space, since the result is wrong without a sign of it. Until it is answered (a) is built. Answered on 2026-12-24 (D343): (c) | Answered |
| OQ-311 | An `m` of `classify_with_sor` that is no whole number, which lasR cuts (V349). Options: (a) use it as given; (b) cut it, as lasR; (c) refuse it. Recommendation: (a): lasR's builders write whole numbers, for which all are the same. Answered on 2026-12-24 (D291): (a) | Answered; built |
| OQ-312 | A point of `classify_with_sor` with fewer than `k` neighbours (V350). Options: (a) the mean over those there are, and a point that has none is left out; (b) nothing is classified, as in lasR. Recommendation: (a). Answered on 2026-12-24 (D292): (a) | Answered; built |
| OQ-313 | Whether `classify_with_sor` keeps a chunk from being cut by the automatic split (EN-12). Its mean and deviation are those of a chunk, so that a cut changes the class of points near the threshold. The split target is a fixed number of points, so that the classes are the same on every machine; but they are not those of `chunk` 0 in lasR. Options: (a) it is cut like others, which EN-12 says by not naming it: else a whole EPT dataset is one chunk, and may not fit in memory; (b) it stays whole, as with `summarise`; (c) (a) with a warning when a chunk is cut. Recommendation: (a): with chunks of any kind the threshold is that of each. Built: (a). Answered on 2026-12-24 (D329): (a) | Answered; built |
| OQ-315 | The raster of a run whose every chunk `stop_if` stopped before the stage. EN-46 writes the raster of a run without a point, all no-data; EN-47 says that a stopped chunk gives nothing and that EN-46 does not apply to it. Options: (a) no file, as `write_las` (ST-9): built; (b) a raster of no-data on the grid of DM-27. Recommendation: (a). Answered on 2026-12-24 (D317): (a) | Answered; built |
| OQ-316 | The extension of a raster that is no `.vrt`. Options: (a) only `.tif` and `.tiff`, anything else refused before the run: built; (b) a GeoTIFF under any name, with a warning. GDAL reads such a file whatever its name, but a pipeline made for lasR meant another format. Recommendation: (a). Answered on 2026-12-24 (D318): (a) | Answered; built |
| OQ-317 | A run with `--keep-going` in which chunks failed and no other gave a raster a value. Options: (a) as OQ-199 for `write_las`: no file, an earlier one stays, and a warning: built; (b) a raster of no-data, which cannot be told from one of a place without points. Recommendation: (a). Answered on 2026-12-24 (D319): (a) | Answered; built |
| OQ-318 | The VRT of a run with `--keep-going` in which some chunks failed. Options: (a) it lists the files of the other chunks, and a warning says that it shows no data where chunks failed: built, as a merged raster holds the values of the others (D319); (b) no VRT, and the files of the others without one; (c) neither. An older file of a failed chunk stays under its name in each, and is not listed. Recommendation: (a). Answered on 2026-12-24 (D327): (a) | Answered; built |
| OQ-319 | When the files that a VRT lists get their names. Options: (a) with the VRT, when the run ends: built. An older VRT stays whole when the run fails, but a run that is stopped after hours leaves none of its files, and until the end there is room for both on the disk; (b) each when its chunk ends, as other files of chunks (EN-37): a run that is stopped leaves what is done, and an older VRT of the same name then shows old and new files together. Recommendation: (a); who wants to keep what is done can ask for `*_<stem>.tif`. Answered on 2026-12-24 (D328): (a) | Answered; built |
| OQ-320 | A fixed need in metres (D253) where the CRS is geographic: its unit is an angle, so that the 20 m of `triangulate` become a buffer of 20 degrees, which reads everything. The largest need decides, so every run over such data with one of these stages reads all points for each chunk. Options: (a) the number is taken as it is, as D253 says of a CRS without a known unit and as lasR does; (b) it is converted with the length of a degree of latitude, 111,320 m; (c) an error at plan time that names the CRS. Recommendation: (b): 20 m are 0.00018 degrees of latitude, and too few of longitude only by the cosine of the latitude, which a factor of its own can add. Until it is answered, (a). Answered on 2026-12-24 (D309): (b) | Answered; to be built by P3a-2 |
| OQ-321 | `transform_with` a raster or a triangulation that its chunk made before a matrix moved the points. The two then have other coordinates, and the heights that come out mean nothing. lasR takes it without a word. Options: (a) an error at plan time that names the three stages; (b) as lasR; (c) a warning. A raster file is not concerned: its coordinates may be those of the moved points. Recommendation: (a), which is built until it is answered. Answered on 2026-12-24 (D310): (a) | Answered; built |
| OQ-322 | What a stage that takes a value of a raster file does with a NaN, which the reader keeps when it is not the no-data value of the file (OQ-297). lasR gives it to the point, whose Z is then what the conversion of a NaN to an integer gives. Options: (a) a NaN is no data, as in a file that names it: the point takes the nearest cell with a value (D250); (b) as lasR; (c) an error that names the file. Recommendation: (a), which is built until it is answered: files that hold NaN without saying so are common, and no height is meant by it. Answered on 2026-12-24 (D321): (a) | Answered; built |
| OQ-325 | The buffer of stages in a row that change points by their neighbours (EN-15): a `sampling_pixel` with `max` of 3 m before a `classify_with_ivf` of 2 m finds 3,358 isolated points in `Topography.las` in one chunk, and in chunks of 47 m 3,355 with the largest need, 4 m, and 3,358 with 7; three other pairs gave the same points either way, and points made to show it differ. Options: (a) the largest need, as EN-15 said and lasR does, which is less to read; (b) the needs of such stages added up, those of rasters and other products not; then each stage sees what it sees in one chunk; (c) (a) with a warning. Recommendation: (b): the promise of FX-18 to FX-21 holds for a pipeline and not for one stage alone, and the needs are small beside a chunk. Built: (b). Answered on 2026-12-24 (D339): (b) | Answered; built |
| OQ-330 | The oldest glibc that the binaries of a release for Linux run with. A program needs the version of the machine that links it, or a later one that its functions ask for. Options: (a) 2.35, by building on Ubuntu 22.04, the oldest image of GitHub's runners: Ubuntu 22.04, Debian 12, Fedora 36 and later, but not RHEL 8 and 9, Debian 11 or Ubuntu 20.04, whose users build from source; (b) 2.28, by building in a container of an older system, which adds an image to pin and to keep; (c) no glibc, by linking musl, whose memory allocator is slower with many threads and would have to be measured or replaced by a new dependency. Recommendation: (a) for 0.1.0, as built, and (b) once somebody asks, since clusters often run RHEL. Answered on 2026-12-24 (D334): (a) | Answered; built |
| OQ-331 | Whether the binaries of a release are signed. They are not: a browser on macOS marks what it fetched, and the system then refuses to start it until the user allows it, and Windows warns of a program that it does not know. `curl` and `tar` do not mark. Options: (a) no signature, and the README says what to do, as built; (b) an Apple developer account and a certificate for Windows, which cost money each year and need secrets in the workflow. Recommendation: (a). Answered on 2026-12-24 (D335): (a) | Answered; built |
| OQ-332 | A name in `remove_attribute(s)` or `keep_attributes` that is of no attribute. The names are full ones, so that `i` in the first removes nothing, and in the second drops `Intensity`, which reads as 0 from then on; lasR says nothing (V365). Options: (a) as lasR; (b) the result of lasR, with a warning that names the stage and the names; (c) an error at plan time, which stops pipelines that run in lasR, such as one that removes an attribute that only some datasets have. Recommendation: (b). Answered on 2026-12-24 (D341): (b) | Answered; built |
| OQ-342 | The outermost cells of the window of a chunk (DM-30). It is the aligned core region with `ceil(buffer / r)` cells on each side, as lasR's, and up to two rows or columns at a side can hold a part of their points alone: the need of a stage never reaches them, but `transform_with` a raster can take the nearest cell with a value from there (D250). Options: (a) they are there, as in lasR, and the window tells which cells are complete, so that a point whose circle leaves these counts as not sure (ST-13), as built; (b) they have no value. Recommendation: (a). Answered on 2026-12-24 (D331): (a) | Answered; built |

## 15. References

- lasR, tag `v0.23`, commit `c16f7aa913fdcdad23e0966850693570d5aaff7d`;
  drafts 1 to 4 followed `devel` at `d106d8a45ef7ce8892963ab710b122f2995ecff4`.
- lasR, `copc-stack`, commit `4c33c16a`: the head of lasR pull request 341,
  closed without merging on 2026-12-11. The branch is deleted; the commit is
  reachable as `refs/pull/341/head` of `r-lidar/lasR`.
- ASPRS LAS specification 1.4, revision 16 (revision 15 for the ranges of
  scan angles of IO-25 and the WKT record of IO-26, in the same words), and
  1.5, revision 00: <https://github.com/ASPRSorg/LAS>.
- GDAL documentation, virtual file systems, `/vsis3/`:
  <https://gdal.org/en/stable/user/virtual_file_systems.html>.
- `crs-definitions` 0.6.0: <https://crates.io/crates/crs-definitions>.
- LASzip, and the `laz` crate: <https://github.com/tmontaigu/laz-rs>.
- COPC specification 1.0: <https://copc.io>; `copcverify`:
  <https://github.com/hobuinc/copcverify>.
- Entwine Point Tile specification:
  <https://entwine.io/entwine-point-tile.html>.
- Virtual Point Cloud specification:
  <https://github.com/PDAL/wrench/blob/main/vpc-spec.md>.
- OGC GeoTIFF 1.1 and the Cloud Optimized GeoTIFF layout.

## Appendix A. Attribute aliases

From `src/LASRreaders/PointSchema.h`. The first name is the canonical one.

| Canonical | Also accepted |
|---|---|
| `X` | `x` |
| `Y` | `y` |
| `Z` | `z` |
| `Intensity` | `intensity`, `i` |
| `ReturnNumber` | `return`, `Return`, `return_number`, `r` |
| `NumberOfReturns` | `NumberReturns`, `numberofreturns`, `n` |
| `Classification` | `classification`, `class`, `c` |
| `gpstime` | `gps_time`, `GPStime`, `t`, `time`, `gps` |
| `Synthetic` | `synthetic`, `Synthetic_flag`, `s` |
| `Keypoint` | `keypoint`, `Keypoint_flag`, `k` |
| `Withheld` | `Withheld_flag`, `w` |
| `Overlap` | `overlap`, `Overlap_flag`, `o` |
| `UserData` | `userdata`, `user_data`, `ud`, `u` |
| `PointSourceID` | `point_source`, `point_source_id`, `pointsourceid`, `psid`, `p` |
| `EdgeOfFlightline` | `edgeofflightline`, `e` |
| `ScanDirectionFlag` | `scandirectionflag`, `d` |
| `ScanAngle` | `angle`, `Angle`, `ScanAngleRank`, `scananglerank`, `scan_angle`, `a` |
| `R` | `Red`, `red` |
| `G` | `Green`, `green` |
| `B` | `Blue`, `blue` |
| `NIR` | `N`, `nir` |

## Appendix B. JSON keys per stage

From `src/LASRapi/api.cpp` and the `set_parameters` of each stage. Every stage
also has `algoname`, `uid`, `output` and `filter` (EN-4); they are not
repeated. Keys in brackets are optional. "Read only" marks a key the stage
reads that lasR's builders never write. The corpus of P0-2 (`tests/corpus`)
holds the JSON lasR writes; `tools/reference/check_keys.py` compares its keys
and value shapes with this appendix and EN-4 to EN-7.

| `algoname` | Keys |
|---|---|
| `build_catalog` | `files`, `buffer`, [`chunk`], [`independent_files`], [`noprocess`]. Read only: [`type`] |
| `reader` | [`xcenter`, `ycenter`, `radius`] and [`xmin`, `xmax`, `ymin`, `ymax`], all arrays. A depth limit is the filter `-depth N`. lasR's builders write one of the two kinds of query, never both (ST-1) |
| `add_attribute` | `data_type`, `name`, `description`, `scale`, `offset` |
| `add_rgb`, `remove_rgb`, `info` | none |
| `classify_with_sor` | `k`, `m`, `class` |
| `classify_with_ipf` | `radius`, `n`, `class` |
| `classify_with_ivf` | `res_x`, `res_y`, `res_z`, `n`, `class`. Read only: `res`, `force_map` |
| `classify_with_csf` | `slope_smooth`, `class_threshold`, `cloth_resolution`, `iterations`, `time_step`, `class`. Read only: `rigidness` (default 1), so pipelines made by lasR always use 1 |
| `classify_with_ptd` | `distance`, `angle`, `res`, `spacing`, `max_iter`, `class`. Read only: `rotation`, which has no effect, as in lasR, with a warning when it is not 0, and `buffer_size` (default 30 m, ST-19) |
| `svd` | `k`, `r`, `features`, `always_up` |
| `filter` | none besides `filter` |
| `edit_attribute` | `attribute`, `value`, which lasR reads as an integer (V17) |
| `filter_grid` | `res`, `operator` |
| `focal` | `connect`, `size`, `fun` |
| `hulls` | [`connect`] |
| `load_raster` | `file`, `band` |
| `load_matrix` | `matrix` (16 numbers), `check` |
| `local_maximum` | `ws`, `min_height`, [`connect`], [`use_attribute`, `record_attributes`, `store_in_attribute`], [`ws_lut`, `ws_lut_min`, `ws_lut_step`] |
| `neighborhood_metrics` | `connect`, `k`, `r`, `metrics` |
| `nothing` | `read`, `stream`, `loop` |
| `pit_fill` | `connect`, `lap_size`, `thr_lap`, `thr_spk`, `med_size`, `dil_radius` |
| `rasterize` | `res`, and either `window`, `method`, [`default_value`] or `connect` |
| `region_growing` | `connect1` (raster), `connect2` (seeds), `th_tree`, `th_seed`, `th_cr`, `max_cr` |
| `remove_attribute` | `name` |
| `remove_attributes`, `keep_attributes` | `names` or `keep`. lasR's builder writes `keep_attributes()` as `remove_attributes` with `keep`; its parser also accepts the algoname `keep_attributes` |
| `sampling_voxel` | `res`, `method`, `shuffle_size` |
| `sampling_pixel` | `res`, `method`, `use_attribute`, `shuffle_size` |
| `sampling_poisson` | `distance`, `shuffle_size` |
| `set_crs` | `epsg`, `wkt`. lasR's builders write both; `epsg` 0 and `wkt` `""` mean absent |
| `sort` | `spatial` |
| `spikefree` | `res`, `freeze_distance`, `height_buffer` |
| `stop_if` | `condition`: `outside_bbox` with `xmin`, `xmax`, `ymin`, `ymax`, or `chunk_id_below` with `index` |
| `summarise` | `zwbin`, `iwbin`, [`metrics`] |
| `transform_with` | `connect`, `operator`, `bilinear`, `store_in_attribute` |
| `triangulate` | `max_edge`, `use_attribute` |
| `write_cog` | `connect`, `resampling` |
| `write_las` | `keep_buffer`, [`version`], [`pdrf`], [`gps_time_type`], which lasR does not have (IO-27); for COPC, the keys of IO-64 |
| `write_lax` | `embedded`, `overwrite` |
| `write_pcd` | `binary` |
| `write_vpc` | `absolute_path`, `use_gpstime` |

Value shapes. The shapes lasR's builders write and the engine reads. A number
is any JSON number; lasR writes floating-point numbers with a decimal point,
`1.0`, and integers without. A key that is not in this table has the shape
its stage's parameter needs (phase 3 onwards).

| Key | Shape |
|---|---|
| `algoname`, `uid`, `output` | string |
| `filter` | array of strings, or string. `""`, `[]` and `[""]` mean no condition; lasR's builders write `[""]` for a stage made without a condition and `[]` for a stage that takes none |
| `files`, `metrics`, `names`, `keep` | array of strings |
| `rasterize`: `method` | array of strings |
| `sampling_voxel`, `sampling_pixel`: `method` | string |
| `buffer`, `chunk`, `res`, `window`, `default_value`, `zwbin`, `iwbin`, `scale`, `offset`, `value` | number |
| `noprocess` | array of booleans |
| `independent_files`, `keep_buffer`, `read`, `stream`, `loop`, `progress`, `verbose` | boolean |
| `type`, `strategy`, `condition`, `data_type`, `name`, `description`, `attribute`, `wkt`, `progress_file`, `log_file`, `profile_file`, `gps_time_type` | string |
| `ncores` | array of integers. `[n, 0]`, or `[n1, n2]` with `nested` |
| `epsg`, `index`, `version`, `pdrf` | integer |
| `reader`: `xcenter`, `ycenter`, `radius`, `xmin`, `xmax`, `ymin`, `ymax` | array of numbers |
| `stop_if`: `xmin`, `xmax`, `ymin`, `ymax` | number |
| `connect`, `operator`, `fun`, `file`, `use_attribute`, `store_in_attribute` | string |
| `size`, `max_edge`, `freeze_distance`, `height_buffer`, `distance`, `angle`, `spacing`, `rotation`, `buffer_size`, `class_threshold`, `cloth_resolution`, `time_step`, `res_x`, `res_y`, `res_z`, `m`, `thr_lap`, `thr_spk` | number |
| `classify_with_ipf`: `radius` | number |
| `class`, `n`, `k`, `rigidness`, `iterations`, `max_iter`, `shuffle_size`, `lap_size`, `med_size`, `dil_radius`, `band` | integer |
| `bilinear`, `check`, `spatial`, `slope_smooth`, `force_map` | boolean |
| `matrix` | array of numbers |

## Appendix C. Changes since draft 1

Draft 1 was reviewed by four independent readers: against the lasR code,
against the format specifications and the crates, for the engine design and
the plan, and against the measurements kept in lasR's EPT and COPC branches.
Their findings were checked before being applied. The main changes:

- `write_vpc` is deferred: it needs footprints in WGS 84.
- Ownership of points was redefined: by source for by-file chunks, half-open
  cells that match the raster cell rule elsewhere, and points beyond the
  buffer are dropped (DM-20 to DM-25).
- The raster rules were completed: the cell of a point, the extent of a
  merged raster, the buffer rule for metrics that stream, and how shared
  cells are combined (DM-27 to DM-33, FX-13 to FX-15).
- The automatic split of octree sources depends on a point target, not on the
  memory of the machine, and is skipped when a stage shows chunks to the user
  (EN-12).
- EPT: schema, scale and CRS come from a probe tile; the hierarchy is read
  without assuming a root (IO-38, IO-39).
- LAS output follows lasR's rule for format and version (IO-25); merged LAZ
  uses variable-size chunks (IO-31).
- The life of output files, missing units, failed chunks, empty chunks and
  `stop_if` are specified (6.7, 6.9, IO-17).
- The I/O scheduler, the S3 credential chain and the HTTP client settings
  were tightened (5.2, 5.3).
- The thread pool rules, the memory budget and the stage contract were made
  explicit (6.4, 6.5).
- Dependencies: `delaunator` is out; `ruzstd`, `robust`, `libc` and
  `windows-sys` are in (10.3).
- The JSON keys, defaults and the result schema were corrected (6.2,
  appendix B).
- Fourteen deviations from lasR were added to section 12.

After P0-2, the corpus of lasR pipelines (`tests/corpus`), run through lasR
at the reference commit, and an independent review of it corrected the
statements about lasR and added what lasR does that this document did not
say. The changes:

- The lasR columns of V16, V18, V21, V25 and V28 were wrong or incomplete;
  V13 now covers files that overlap at a buffer of 0.
- V29 to V44 were added: return numbers above 7, the WKT of a CRS known by
  its code, format 6 output from GeoTIFF keys, the EPT order of CRS
  preference, the EPT depth limit, the listing of per-chunk outputs with
  empty chunks, empty files and −9999 metrics for chunks of buffer points,
  `set_crs` on GeoTIFF keys, the types `add_rgb` creates, classes above 31,
  thread order of merged sums, user-defined CRS, `-keep_every_nth`, an abort
  on extra bytes, `skew` and `kurt` precision. Each names the corpus case
  that shows it.
- OQ-15 to OQ-21 were added for behaviours that are neither defects nor
  conventions: `area`, GUID and file source ID, two WKT records, bit 4 of the
  global encoding, what `set_crs` by code writes, the EPT probe tile, the
  default COPC density.
- Statements about lasR were corrected in DM-8 (it cited IO-21 for IO-23),
  DM-25, DM-35, DM-36, IO-23 (lasR keeps the `liblas` WKT copy), IO-26,
  IO-64, EN-4 (`[""]`), EN-6 (`chunk`, `files`, the default of `ncores`),
  EN-7, ST-3 (`bin` is an index; metrics per chunk with points; `crs`),
  ST-5, FX-8 and FX-11. DM-23 now says that the grown region is closed. ST-1,
  ST-7, ST-9, IO-25, IO-35, IO-38, IO-58, EN-9, EN-21 and EN-46 name the
  deviations that concern them.
- Appendix B gained a table of value shapes, which `check_keys.py` checks,
  and notes on the keys lasR never writes.

A second review of the corpus then made the following changes:

- ST-3 defines `crs.epsg` for every form of CRS; V22 and V30 say what
  follows for summaries and rasters, and the golden files tag those fields
  from the CRS of the sources.
- V45 to V47 were added: rectangles tested as circles in a reader that also
  holds circles, unsigned 64-bit extra bytes, and the fall back to formats 0
  to 5. IO-25 now keeps format 6 or more when a source has it, and fails on
  a value only for an explicit `pdrf` below 6.
- DM-31 gives a circle cut by the catalog box the mask of the whole circle;
  DM-22 and ST-1 test each query against its own shape; DM-29, DM-33 and
  DM-25 say what a per-chunk raster holds at a buffer of 0, and OQ-22 asks
  whether to keep it.
- V16, V18, V22, V25, V26, V28, V30, V36, V39, V43 and V44 were corrected or
  completed; IO-26 says when the WKT record is extended; ST-2 and EN-48 say
  what `info` and the log files must hold; DM-3, DM-8, EN-4, EN-8 and FX-11
  were completed.

A third review made IO-25 apply its check of values to every output format,
added V48 for an explicit version without `pdrf`, and corrected V21, V39,
V47, DM-31, ST-4, OQ-20 and OQ-22. OQ-23 asks whether a metric name should
be split at its last underscore.

The remote measurements of phase 0 (P0-6) confirmed D11, raised the ceiling
of IO-6 to 64 with growth by half, made the byte estimate of IO-42 per
octree depth, corrected the opening of section 5.2, which had misread lasR's
benchmark, added a note on the defaults of the HTTP client, and added OQ-24
on the trusted roots. D13 records that the owner accepts the license of the
bundled root certificates. A run on a quiet machine (P0-7) confirmed the
decoding speed of `laz` and updated the measured baselines of section 10.1.

Draft 3 closes phase 0. D8, D9 and D11 are confirmed by the corpus and the
measurements; D13 to D15 record the owner's decisions on the license of the
root certificates, LAS 1.5 (OQ-5) and unreadable read units (OQ-13); section
10.1 gives the baseline measured beside each target, and the targets are
kept.

Draft 4 applies two reviews of draft 3, a critique the owner passed on and
an independent review, and the owner's answers of 2026-12-12 to OQ-3,
OQ-16 to OQ-19 and OQ-24. Statements about lasR were checked in its source
and, for V54 and V58, by runs in the reference image. The changes:

- D16 to D20 record the owner's answers: GUID and file source ID, the
  `liblas` copy of the WKT record, bit 4 of the global encoding, an EPSG
  table (DM-40, which brings OQ-3 forward to phase 1), and the trusted
  roots of IO-16. D14 keeps LAS 1.5 out of version 1 as a scope decision;
  its earlier reason was wrong: LAStools writes LAS 1.5 and LASlib and PDAL
  read it.
- IO-25 is complete: `version` is lasR's minor version; the format is
  always chosen among those the version allows; `pdrf` 4, 5, 9 and 10 are
  refused; records that must be extended; the sources that count; merged
  files; the scan angle ranges of the LAS standard.
- IO-26 writes one CRS per file, in one form per point format; the WKT
  record ends with one NUL. IO-23 defines the header text, the order of the
  records and the extra-bytes descriptors that a writer produces. DM-36 to
  DM-38 and ST-3 follow the EPSG table.
- IO-17, D15 and section 9 cover read units that cannot be read for any
  reason, and say what the report holds for a missing page.
- QR-4 holds while the bytes kept stay below the limit of IO-12 and is
  checked in P2a-4; IO-6 gives its adaptive rule in full; IO-8, IO-9,
  IO-13, IO-16, IO-21, IO-24, IO-29, IO-42 and EN-22 fix values that were
  left to guess; QR-9 says what continuous integration compiles for arm64.
- FX-11 gives the formulas of the metrics, FX-12 their JSON form and FX-15
  the cells of a window, all checked against lasR's code.
- DM-9, DM-19, DM-21, DM-37, EN-9, EN-12, EN-34, EN-44, EN-47, ST-6, CL-1,
  IO-27, IO-38, IO-56 and VF-4 were completed or corrected; CL-4 defines
  `lasr info --json`; the `--threads` default follows EN-6; appendix B
  scopes `method` by stage.
- V20, V25, V30, V31, V47 and V48 were corrected; V49 to V58 were added.
  The corpus gained `crs_wkt_and_geotiff_pdrf6`; its cases were retagged
  with the new deviations, and those that tagged the NUL of the WKT record
  or an option of an answered question were corrected.
- Section 10.1 labels the figures computed rather than measured, gives the
  timings of QR-5 as measured, and says how lasR's threads compare at 16.

A second review of draft 4 led to these changes, decided by the owner where
they change behaviour:

- DM-40 is delivered by P1-1, since DM-36, IO-26 and CL-4 need it in
  phase 1; QR-12 pins the crate and its feature.
- A WKT record makes a file LAS 1.4 (IO-25, V59): LAS 1.4 R15 defines a WKT
  CRS for formats 0 to 5 only there, and PDAL reads none from lasR's LAS
  1.2 copies. With an explicit `version` below 4, a WKT CRS is written as
  GeoTIFF keys or refused.
- ST-3's `epsg` for a CRS known by codes is that code, never one read from
  the table's WKT; DM-36 reads a `BOUNDCRS` through its source CRS; DM-40
  notes the WKT 2 entries and the 32 whose WKT carries another code.
- DM-35 follows lasR's order for EPT, so V32 is no longer a deviation;
  D16 keeps the GUID of one source file and gives 0 for EPT and for files
  that receive points of several files; DM-19, DM-37, IO-25 (`version` 4,
  rebuilt records), FX-10, FX-11 (lasR's rank), FX-12 (a fractional part),
  EN-9 and EN-44 (failed chunks in the run report only) and D8 were
  corrected.

Draft 5 moves the reference from `devel` at `d106d8a4` to the tag `v0.23`
(D22), 20 commits later, and records the owner's answers of 2026-12-21: to
OQ-20 (D21, V60), and to OQ-25 to OQ-28, which the move raised (D23 to D26,
V61). lasR v0.23 writes the same JSON for every pipeline of the corpus. Run in an
image built from it, 7 of the 167 cases of draft 4 gave another outcome,
result or output, each explained by an upstream commit; the standard output
of two cases changed with the progress bar of a streamed pipeline (lasR
issue 168), which no golden file holds. The changes:

- Circles that cross the catalog box (lasR issue 147): lasR now keeps their
  centre and radius (`reader_circles`, `write_las_circle_edge`,
  `rasterize_circle_edge`), and a circle whose disc holds its clipped box
  becomes that box (`reader_circles_covering`, `rasterize_circle_covering`).
  OQ-25 asked whether to follow; the owner answered yes (D23): DM-19,
  DM-27, DM-31 and ST-3 follow lasR, and V16 is no longer a deviation.
- `summarise` metrics (lasR issue 249): one row per chunk whose area counts,
  0 for `count` and `null` for the others when the chunk has no core point
  (`summarise_metrics_empty_chunks`, `summarise_metrics_buffer_only`,
  `summarise_metrics_emptied_chunk`). OQ-27 asked whether to revisit the
  choice of draft 4; the owner answered yes (D25): ST-3, EN-44 and EN-46
  follow lasR, and V36 is no longer a deviation. FX-12 says how `summarise`
  writes no-data.
- Extra bytes (lasR issue 320): lasR skips the descriptors of types 0 and
  11 to 30 when it reads and drops them, with their bytes, when it writes,
  where it aborted before (`extrabytes_all_types_write`, and lasR's two new
  fixtures, read and written). OQ-28 asked whether lasr-rs should do the
  same; the owner answered no (D26): DM-3 keeps them and V43 records the
  difference. The fixtures are in `tests/data/lasr`.
- Two statements that rested on lasR's code are now shown by cases: the
  −9999 of a metric that needs two points on a chunk of one point (FX-12,
  `summarise_metrics_one_point`), and the buffer points that `head n`
  counts (FX-16, `reader_head_buffer`).
- The reader filter `head n` (lasR issue 245) is new. OQ-26 asked whether
  to support it; the owner answered yes, on every kind of source (D24):
  FX-16 defines it, V61 records that lasR ignores it on an EPT source and
  on other stages, and eight cases show it.
- `edit_attribute` of a missing attribute now fails in loaded mode too
  (lasR issue 243, ST-4, `edit_attribute_missing`); `add_attribute` refuses
  an attribute of another definition with a new message (lasR issue 332,
  ST-5, `add_attribute_conflict_source`); `write_vpc` declares version 2.0.0
  of the pointcloud extension and `pc:count` is read as a 64-bit number
  (lasR issue 336, IO-46).
- QR-1's baseline is given at v0.23, measured on a quiet machine in P1-0
  beside `d106d8a4` in the same session. lasR's read loops changed (lasR
  issues 371, 168 and 379): `read` is 3 % faster on one thread and 21 %
  faster at 16, so `laz` loads the tile 1.44 to 1.72 times as fast as
  lasR's `read`, against 1.51 to 2.14 in phase 0. QR-5's figures are remote
  and were not measured again.

The other changes of v0.23 concern stages of later phases and change no
statement of this document: sampling, `filter_with_grid` and
`classify_with_ivf` no longer write outside their grids (lasR issue 354),
`transform_with` gives the points outside a triangulation or on no-data
the value of the nearest point or cell instead of dropping them (lasR issue
270), a grid of more than 2,147,483,647 cells is refused ("Too many cells in
this grid"), and an error message names missing cloud credentials (lasR
issue 380).

P1-1, the core types, checked the statements of this document on the CRS
and on grids against its code, two reviews and six new fixtures and corpus
cases run through lasR v0.23 (`crs_geotiff_custom_projection`,
`crs_wkt_bytes_after_nul`, `crs_wkt_empty_and_geotiff`,
`crs_wkt_esri_authority`, `crs_wkt2_compound_root_code`,
`crs_wkt_evlr_and_geotiff`). The changes:

- D27 to D32 record the owner's decisions of 2026-12-21: only an EPSG code
  is the code of a CRS (V62); no limit of 2,147,483,647 cells on a grid
  (V63); the parts of a compound WKT that carry no code take those of the
  EPSG table for its root code, under the conditions D29 states, and a
  raster gets their keys (D31, V65, answering OQ-30); an empty WKT record
  gives way to the key records (D30, V64, answering OQ-29); and the WKT
  record comes before the keys wherever it sits (D32, V66).
- DM-36 and ST-3 read GeoTIFF keys by four rows in order: "key 3072, else
  key 2048, 32767 counting as absent" reported a projection of user-defined
  keys on an EPSG geographic base (keys 1024 = 1, 2048 = 4269, 3072 =
  32767) as that geographic CRS, with its WKT. Every value of key 3072 other
  than 0 that is not a code makes such a projection, and the kind of a code
  of the EPSG table is the table's, so that it agrees with the WKT the CRS
  gives. DM-36 defines the CRS made of user-defined keys that DM-38
  refuses, gives the linear unit of keys, lists the kinds that CL-4 and
  IO-26 tell apart, reads a WKT as GDAL does (what follows the first root
  is ignored, but for ESRI's compound form; a compound of fewer than two
  parts is refused), and refuses codes below 1 and unit factors that are
  not finite and positive; CL-4 reports unit names as written. DM-40 gives
  its counts by kind.
- DM-35 says which WKT record is the CRS of a file that holds several, and
  takes it up to its first NUL, as lasR does, where IO-26 spoke of trailing
  NULs; user IDs are compared as LASlib compares them.
- DM-16 states the conditions of the integer cell path as P1-1 applies them
  (`crates/lasr-core/src/grid/integer.rs`): the bound of phase 0 without its
  two separate tests of the resolution and the edges, which refused grids
  whose offset is far from the data although they qualify;
  `docs/benchmarks.md` records the change. DM-28 says that lasR's results
  are those of its amd64 build, without fused operations, gives the size of
  a grid and when none can be made; DM-29 says that lasR's snap compares
  with `<`.

P1-5 part 1 (pull request 10), the byte sources and the HTTP client,
checked sections 5.1 and 5.2 against its code, its tests against a local
server that injects faults, and an independent review. The changes:

- D33 records the owner's decision of 2026-12-21 that bounds a request in
  time: idle timeouts alone let a server that sends a byte now and then hold
  a request without limit. IO-8 now gives every bound of an attempt, the
  headers timeout and the minimum rate of a body among them, and the worst
  case of one attempt.
- IO-1: a later answer may not contradict the length learned. IO-2: other
  schemes are refused by name, a known scheme without `//` is an invalid
  location, spaces around a location are ignored, and a URL may carry user
  information, sent and never printed. IO-4: a location that cannot be
  parsed prints nothing that could be user information or a query string,
  and no logger may enable the trace level of `ureq`.
- IO-9 says which failures are transient connection errors and which are
  final. IO-13 says what a connection opened is, and that connections cannot
  be split between metadata and point data.
- IO-15 says what is asked and refused for encodings, what a ranged answer
  must be, that its body is read no further than its `Content-Range`, when a
  200 to a ranged request is accepted, how an answer without framing is
  taken, and how redirects are followed and their `Location` resolved.
- IO-16 gives the forms of `NO_PROXY`, CIDR included, says that an empty
  value is absent, that SOCKS proxies are refused, that `http` URLs go in a
  `CONNECT` tunnel through a proxy (OQ-31 asks what to do when a deployment
  needs otherwise), when the bundles are read, and which bundles are errors.
- IO-41 gives one rule for the locations derived from a base, EPT files and
  the hrefs of a virtual point cloud, for local paths, URLs and S3 keys.
- AR-4 says that "no native code" concerns product builds: the tests of
  `lasr-io` build the TLS provider for their server whatever the features.
- The closing paragraph of 5.2 lists what P1-5 learned of `ureq`'s defaults,
  which `docs/benchmarks.md` records after P0-6's table.
- A second review found that a call could still go on without end: `ureq`
  reads inside one call as long as the bytes give no body, so endless
  trailers, slow chunk framing and a TLS record sent slowly put off a check
  made on the body. IO-8 now counts the minimum rate on the bytes that
  arrive from the network, below TLS, checked after every read from the
  socket, and states the worst case that follows; IO-15 bounds what an
  answer may send beyond its body, and reads an unused body only when it is
  short and its length announced. IO-2 and IO-4 refuse an `@` after the
  host, so that what is printed of a URL can never be part of a password,
  and refuse other text around a URL; IO-15 reads every content coding and
  every transfer coding; IO-16 says how `NO_PROXY` reads prefix lengths,
  IPv4-mapped addresses and zones.
- A third pass: IO-15 says that the read that brought the end of the
  headers is not counted, and which honest framing the allowance refuses, a
  setting; IO-2 makes S3 buckets follow S3's rules for names and refuses a
  query string or fragment in an S3 location, says that a signed URL with an
  `@` in its query string is given with `%40`, and keeps its `@` rule for
  what users give, a redirect's `Location` being read by RFC 3986 alone.

P1-2 part 1, the reader of uncompressed LAS files, read every LAS fixture
against what PDAL and lasR read from it, and the corpus cases of its row
against their golden files. The changes:

- DM-3 says, as lasR reads them, where the extra-bytes descriptors come
  from (several records one after the other, else an extended record), the
  size of a descriptor of type 0 and above 10, that a typed attribute the
  records do not hold whole is kept and reads as 0, and how opaque
  attributes are named. OQ-32 and OQ-33 ask what a taken name and a scale
  of 0 do; as built, the bytes are carried unread with their descriptor,
  where lasR loses or replaces the values.
- IO-24 lists the defects LASlib tolerates besides those of draft 5, says
  which records a file holds, and which headers are errors; OQ-33 and OQ-34
  propose that a header scale of 0 and a record length too short for the
  format are errors, where lasR reads constants or misaligned records.
  IO-22 refuses the other versions as it refuses LAS 1.5 (OQ-35).
- IO-33 says when building the catalog lists the extended records of a
  file: whenever no variable-length record holds a WKT, since only then
  can the WKT record be an extended one (DM-35, D32).
- 21 cases of the corpus whose golden point clouds show V15, V28 or V29 did
  not name them in their deviations (the 17 `crs_*` cases,
  `defect_header_bounds_stale`, `extrabytes_all_types`,
  `extrabytes_all_types_write`, `summarise_extrabytes_conditions`); they do
  now (VF-3).
- The owner answered OQ-32 to OQ-35 on 2026-12-22 (D34 to D37) and chose
  the descriptors of variable-length records before those of an extended
  one (D38), with V67 to V71. DM-3 no longer says that LASlib reads the
  latter only when the former are absent: it lets them replace the
  others. IO-24 bounds what a file can make a read allocate, 16 attributes
  read as 0 at most, which the owner confirmed as D39 (V72), and the
  warnings of a reading, 32; it defines the point data, which decide a
  record length shorter than the format (D36). IO-33 says when extended
  records are listed when a file is opened, and that a short window is
  enough when the length of the object is not known.
- A second review: D36, IO-24 and V69 no longer say that misaligned values
  are never read, since stray bytes can give short records the size of full
  ones; the descriptors of extended records are used when no
  variable-length record holds a whole descriptor, several of them read one
  after the other, which V71 adds to its differences; the warnings of a
  reading are bounded per kind, so that each kind that occurred is given;
  V68 says what lasR does with a scale or offset that is not finite; OQ-36
  asks about extra-bytes attributes named as the aliases of appendix A.
  The owner kept D36 on 2026-12-22, knowing that the size is not a proof.

P1-5 part 2, the I/O scheduler, checked section 5.2 against its code, its
tests on a clock of their own against the local server, which now limits
its rate as a test grants bytes, and a simulated link. The changes:

- IO-6 says which bytes are compared (those of bodies, as they are read),
  that the interval before the first is empty, so that a run starts by
  growing the limit, usually to 18, that each throttling answer, timeout or
  lost connection halves the limit, also in a wave, and which failures do
  not, that the limit grows whether or not requests wait, and that every
  request the limit lets start is started at once, in the order of need.
- OQ-37 records what the simulation showed: on a link slower than the
  ceiling times the minimum rate of D33, whose rate varies by 10 % from one
  second to the next, the growth rule takes the limit back to the ceiling
  between the waves of cuts, and every read runs out of retries. IO-6 points
  to it; nothing is changed until the owner answers.
- IO-7: the idle pool is the ceiling, per host and in all; it has no
  setting of its own.
- IO-9: the final error names the attempts; a request in back-off holds no
  place and goes before those queued after it; with the defaults no wait
  passes 4.8 s.
- IO-10 says how ranges are merged and split back. IO-11 says what is
  metadata, that a read inside what was kept, or of bytes on their way,
  makes no request, and that the cache has no bound, for P2a-4 to account
  for (EN-23). IO-13 defines each counter. IO-17 says what the scheduler
  gives a reader for a unit that cannot be read. A paragraph after IO-17
  says what cancelling does to remote I/O and how promptly.

A first review of P1-5 part 2 (pull request 12) found that its tests hung
on Windows, that a panic in an attempt killed a worker, that a batch had
no backpressure, and three flaws of the rule of IO-6. The changes:

- A test server cannot stop on Windows while a client keeps a connection
  open; the tests now close their clients first, and a test server that
  cannot stop fails the test within 10 s, saying why.
- Section 5.2 says what a panic in an attempt does (EN-43). IO-14 says what
  P1-5 builds of it: requests held back while the point data readers have
  not taken passes a setting. IO-6 says that the end of an interval is an
  event of its own, and names its three flaws; IO-10 that two opens of one
  URL are two objects. IO-13 says which counters can differ from what
  servers saw, and by how much, that a read unit fetched again is counted
  when the cache of IO-12 says so, and what time waiting covers; QR-5 that
  it bounds attempts, not time in the queue.
- OQ-37 now holds the comparison of five rules for IO-6 and recommends B
  with one halving per interval; IO-6 is not changed until the owner
  answers.

The second round on pull request 12 found why one test hung on Windows and
built the rule the owner chose for IO-6. The changes:

- IO-6 is rewritten as rule E of OQ-37 (D40), with its constants and which
  of them are settings; two are new, the pause and the margin of the cap.
  OQ-37 is answered; OQ-6 names what only a real second host can settle.
- Building the rule showed three things that its simulation, which looks at
  the limit at every step, could not. The scheduler did not wake at the end
  of an interval when the limit was at the ceiling, nor could it when every
  worker held a request, so that a link that slows would have been capped
  only at the next event, up to a minute later: it now wakes at the end of
  every interval in which requests waited, one worker more than the ceiling
  watching the clock. A request held back by IO-14 counted as waiting for a
  place. And the cap takes few bytes for a slow link: OQ-38.
- The test on Windows did not hang: every request took 0.2 s there. Idle
  workers of the scheduler woke each other without end while anything was
  due later, and kept the lock from the worker that ended a request. A fault
  of the scheduler on every system, no rule of this specification: on Linux
  it cost processor time only.

The second review of pull request 12 found the scheduler sound but for the
rule of its limit, and a narrower form of the wake-ups that the round before
had fixed. The changes:

- IO-6 states the flaw of its rule, D49 records that it is merged with it and
  settled in P1-5c, and OQ-38 holds what was measured, what was simulated and
  the candidates.
- IO-14 says which bytes its bound does not cover, the first reads of whole
  objects, and by how much they can pass it; a whole object whose length is
  known now counts. IO-13 says when a retry is counted; one never made no
  longer is.

P1-5d looked for the cause of a test of the scheduler that hung under load,
the test of a panic in an attempt (EN-43). It changes no requirement:

- The test server of VF-6 counted a body as waiting for a grant for some time
  after its last bytes had been sent, and a grant meant for the next body was
  lost. The scheduler had reported the panic, given the place back and sent
  the next request. Another test once found the waiting time of IO-13
  different from the times at which the requests arrived. For the same reason
  the test's clock can move before they have arrived, while the waiting time
  is right: shown by forcing that order, not seen in the failure itself.

P1-5f built what the owner decided on a weakness that P1-5d had found by
making a rule of the limit panic (D130). The changes:

- EN-43 and section 5.2 say what a panic in the scheduler's own bookkeeping
  does. Before, the read of point data that met it was told that the run was
  cancelled, one of metadata hung, with every later read of the same bytes,
  although other workers lived, and the next read hung when no other worker
  was idle; a later one could start a worker and be answered.
- The review found that the error could not be told from that of a unit that
  cannot be read, so that a reader with `--allow-missing` would have skipped
  every remaining unit and a run with `--keep-going` failed chunk by chunk.
  It is now an error of its own kind, and IO-17 and EN-44 say that neither
  option passes over one that ended the run, a cancel included. This follows
  from D130, by which the run is cancelled.

P1-8c built what the owner decided on answers that are no unit at all (D163,
D165, D171, D172). Until then a sign-in page sent with 200 counted as a damaged
tile or page of an EPT dataset, and `--allow-missing` left it out. The changes:

- IO-17 says how a tile and a page begin, that an answer which does not begin so
  ends the run, what comes first when the answer has other faults, and what a
  local file is that does not begin so. `Error::NotTheFile` is its error, and
  EN-44, IO-38 and IO-39 name the rule.
- An answer of fewer bytes than a tile begins with ends the run too. One without
  any, in place of a tile or a page, is first retried like a 503 (D176, OQ-137):
  no tile and no page is empty. IO-9 and IO-6 name it.
- A message in JSON in place of a page ends the run too, when it is whole and
  names no node (D171, OQ-135), an object without members but for the root page.
- So does a remote LAS or LAZ file that is none at all (D172, OQ-136), which was
  an error of that file.
- IO-11: a read no longer joins a request in flight whose last reader has gone,
  as P1-5g had it, but asks for itself. The review found that the next query of
  an EPT dataset was given what the server had sent for the query before it, and
  a second catalog the time-out of a header that the first had left.

P1-6d built what the owner decided on failures of the network and on signed
links with `--allow-missing` (D149, D154). Until then a unit that could not be
fetched after the retries was missing, whatever the reason. The changes:

- IO-17 has one table of what ends the unit and what ends the run, for plain
  HTTP, S3 and local files; the codes of S3 follow it, those of a server in
  trouble now among those that end the run. EN-44 points at it.
- 403 has a kind of failure of its own (`Failure::Refused`), so that every kind
  of failure is wholly of the object or wholly of the run.
- The review found that a 416 to a range within the object left out pages that
  were there. No range is asked for past the length that is known, so that such
  an answer contradicts it: every 416 that does not show the end of the object
  now ends the run, `InvalidRange` of S3 among them.
- An error of a local file that may pass ends the run (D162, OQ-116): the review
  used up the file descriptors, and tiles that were there were listed as
  missing. What a local file is, is asked before it is opened, and a file that
  shrinks while it is read is an error in place of fewer bytes.
- A remote tile that is no LAS file at all ends the run (D163, OQ-117), and so
  does a hierarchy page that is no JSON object (D165, OQ-118); P1-8c built both,
  see above.
- 401 ends the run, by the reason of D145: the server asks for credentials that
  are missing or wrong, which concerns every request.
- A link whose signature expires ends the run (D154, OQ-105): a 403 is of the
  run when the URL has a query string that is not empty, that of a redirect
  included (D158, OQ-115).
- `OperationAborted` of S3 is retried, as AWS asks. IO-6 and IO-9 name the two
  codes of S3 that are retried with a status that is not.
- The remote catalog needed no change: it stops at the first header that it
  cannot read, with the error of that file, and keeps nothing of it. A test
  shows on which side each failure falls there, also beside a VPC that was
  redirected, which is said of a file that is not there alone.
- A LAX file is only looked for beside a local file (IO-48), so no index is
  ignored for a failure of the network, and D55 stands as it is.

P1-6c built what the owner decided on S3 access that stops working during a
run with `--allow-missing` (D145). The review of P1-5e had found that the pages
of a COPC file were then listed as missing for good, also after the access
worked again. The changes:

- IO-17 says which errors are of the unit and which of the run, with a table of
  the codes of S3 and what decides without one; IO-20, IO-36 and EN-44 follow.
- The common case is keys in the environment that expire: S3 answers
  `ExpiredToken`, which is an error of the request like any other. The object
  that read the code therefore marks it, by a kind of failure of its own
  (`Failure::Access`), which the scheduler passes on.
- `InvalidRequest` and `InvalidArgument` say several things, some of them of
  one object, such as one encrypted with a key of its owner. They end the run,
  which loses no data in silence.
- The messages of a refusal say where the credentials come from: the
  environment, which of the shared files, or which endpoint.
- The review found two ways left to take a refusal of the credentials for a
  missing unit. A refusal whose body was cut was judged by its status, so that
  `InvalidAccessKeyId` left out pages and `ExpiredToken` asked for no new
  credentials: a lost body is now a failure that is retried. And a 403 with a
  code of another store was a missing unit: it ends the run.
- The owner answered both questions of the package: OQ-103 (D149) and OQ-104
  (D150).

P1-2 part 2 added the LAS 1.5 files of LAStools, the LAZ files whose
counts disagree and the fuzz targets of the LAS reader. The changes:

- QR-8 says how fuzzing runs, and that an allocation out of proportion to
  the input is a finding as a crash is (D45), with the bound that the
  targets check.
- V20 names the case that shows lasR reading the LAS 1.5 files of LAStools
  (`summarise_las15`). D14 holds as written: the files have a header of
  393 bytes and the LAZ item `POINT14` of version 4, and PDAL reads them.
- The review of part 2 found that the fuzz targets could not see a lost
  limit on memory, nor anything beyond the first 64 KiB of a file. The
  bounds of QR-8 come from measuring every call on the fixtures, on the
  50,000 inputs that the reviewer's runs had kept and 36,000 that the runs of
  this round kept, and on some 800 files made to cost the most, up to
  256 KiB long. The most, in times the input, for files of 8 KB and more:

  | Call | Files made to cost the most | Inputs of the reviewer's runs | Allowed |
  |---|---|---|---|
  | Opening and all but the next two | 7.7: 376 extra-bytes descriptors of one byte, whose names and descriptions are not UTF-8 | 4.1 | 16 |
  | Reading points | 8.4: records of 20 bytes with the 16 attributes of D39; no uncompressed file passes 8.6 | 2.4 | 12 |
  | The CRS | 62: a WKT of one-digit values, each 2 bytes of text and 40 in the tree of the parser, whose lists hold three times that while they grow (60 times the text), and copies of the text | 2.0 | 100 |

  The inputs of this round's runs, some of which start from the files made,
  stay within those of the files made. A file of less than 4,000 bytes held
  at most 15,176 bytes but for such a WKT (169,640), against the 64 KiB
  allowed whatever the size. Without the limit of D39, a file of 64 KiB
  (`fuzz/seeds/zero_columns_64k.las`) takes 35 times its size to read, and
  fails.
- D46 limits the license NCSA to `libfuzzer-sys` (`deny.toml`).

P1-5c compared the rules for the limit of IO-6 in two rounds and built what
the owner chose with its tables (`docs/benchmarks.md`). The changes:

- IO-6 is rewritten: the limit looks at each request in flight, not at the
  bytes of an interval (D81), and only failures that are more than 1 in 20
  halve it, 500, 502, 504 and connections that cannot be opened among them
  (D80). The settings `growth_threshold_percent` and `probe_pause` are gone,
  and `failure_percent` is new.
- D80 and D81 answer OQ-38; D81 replaces D40. OQ-6 and the plan's note for
  P2b-4b hold what only a real host can show.
- OQ-100, new and answered: the rule as compared could raise the limit without
  a proof. The rule as built does not, and asks for no new proof after a raise
  that lets no request start (D148).

P1-2c bounded the WKT that is parsed and added the fuzz target of the CRS.
The changes:

- A WKT of more than 100,000 bytes is kept and not parsed (D75, DM-36,
  IO-24), as GDAL and so lasR do: the case `crs_wkt_evlr_long` shows a WKT of
  100,001 bytes in lasR, and V53 what its writer makes of it. V110 says what
  such a WKT hides when the file holds GeoTIFF keys too. The limit was 65,535
  bytes until OQ-56 was answered.
- With that limit the CRS no longer needs 100 times a file: 72 times its
  first 100,000 bytes and 8 times the rest, at most 8.6 MB for the longest
  input instead of 26 MB (QR-8). A small file is still allowed much, since a
  short WKT costs as much for its size as a long one. Measured, in times the
  input, over the fixtures, the seeds, 25,000 WKTs of up to 100,000 bytes and
  2,500 of up to 250,000 made at random from nodes in nodes, a third of them
  in a LAS file too, and 1,400 files of many small records:

  | Call | The most | Allowed |
  |---|---|---|
  | A WKT alone | 61, for 32,769 values of one digit (65,540 bytes); 5.8 MB for one of 99,578 bytes | 72 up to 100,000 bytes, 4 beyond |
  | A WKT that is too long | 1: the copy of its text | 72 up to 100,000 bytes, 4 beyond |
  | GeoTIFF keys | 2.2, for 2 KB: the records and the list of the keys | 4 |
  | The CRS of a LAS file | 60 for such a WKT, 5.9 MB at the most; 5.3 for 4,100 extended records without a WKT | 72 up to 100,000 bytes, 8 beyond |

  No input took more than 84 % of what it is allowed, the 64 KiB counted.
  Without the limit, a WKT of 159,992 bytes (`fuzz/seeds/crs/long.wkt`)
  takes 8.5 MB where 7.5 are allowed, and the same in a LAS file 8.8 where
  7.8 are: the targets `crs` and `las_open` fail on their seeds.
- A fuzz run starts from what the last one on `main` found (OQ-55).

The first half of work package P1-9 (2026-12-22) builds the catalog of local
files, directories and VPC files in `lasr-io` (`lasr_io::catalog`):

- IO-43 says how the kind of an input is told, that `.lax` files are passed
  over and what one file is, IO-44 what bounds that are none are, and what a
  VPC feature of zero points is (V100, V103, V104).
- IO-46 says which asset of a feature is its file, which form of the CRS
  counts and when a warning says that two forms disagree, what a value that
  is absent, `null` or of another type becomes, and how the memory a VPC
  costs is bounded (V101, V102). IO-47 says which files are opened when the
  catalog is built, and that what a VPC supplies stands, but for the index.
- DM-39 defines when two CRS are the same.
- What lasR does was run in the reference image on variants of
  `edges/tiles.vpc` and `edges/tiles/west.las`. OQ-50 to OQ-52 asked about the
  forms of a CRS in a VPC, bounds that are none, and a count of 0 in a VPC.
- The owner answered them on 2026-12-22 (D70 to D72) and had one file
  reached twice refused (D73, V106).
- An independent review found that the catalog could hold wrong facts and
  say nothing. IO-47 now compares the box, the kinds and units of the CRS and
  its vertical part, and IO-46 tells a WKT that cannot be read. The files of
  a VPC are looked for when the catalog is built (IO-44, V105); a `..` in a
  local path is left to the file system (IO-41); warnings are bounded over
  the catalog; the bound on memory in IO-46 names the path of the directory.
  V107 records the rounding of lasR's writer, OQ-53 asks which box stands,
  and OQ-54 whether an `href` is a URI.
- QR-8 gives the bounds of the fuzz target of the VPC parser, from inputs made
  to cost the most, for files of 4 KB and more: 5.6 times the input, 513
  features of 98 bytes with a CRS each, where every list has just grown; 62
  times the text for one WKT of one-digit values, as for the LAS reader; 2
  for a WKT that is not parsed; 0.3 for everything but parsing. A file of one
  feature held at most 10,884 bytes over the codes 1 to 33,000.

P1-3, the LAZ reader, read every LAZ file of the tests against what LAStools'
`laszip` decompresses from it, and LAZ files that `laszip` and PDAL made from
the synthetic LAS fixtures against their LAS twins. The changes:

- IO-29 says how the chunk table is found and when it cannot be used, as
  LASzip reads it, that a file of variable-size chunks without a usable
  table is an error, which LASzip records are refused, what follows when a
  layered chunk stores another count than the one derived, or a chunk does
  not end where the table says, and that a unit decodes from bytes the
  caller holds. IO-30 says which values the skipped layers hold and how they
  are kept from the columns.
- IO-24 says when the chunk table of a LAZ file is read to decide between
  counts that disagree, that chunks beyond the count are a warning and a
  count beyond the chunks an error, and that lasR refuses a LAZ file whose
  record length is shorter than its point format, as LASzip checks the
  length against its items, where V69 says what it does with an
  uncompressed one.
- DM-14 says what "differ by a multiple of the scale" means for offsets in
  `f64`, and how values round.
- V73 records that the count of a LAZ file of point-wise chunks whose
  chunks hold more points is read, where lasR fails.

The first review round of P1-3 (2026-12-22) and the owner's answers changed:

- IO-29 lists the item versions that are read, each shown by a file that
  LASzip's own encoder wrote: `laz` decodes extra bytes of version 1 and
  a WAVEPACKET13 of version 2 with the code of another version. Files with
  the first are refused (D41, V74).
- IO-29 says what bounds the memory of a read, that the records before a
  range are not kept, that a unit counting more than 4,096 points a byte is
  refused as a sanity check (D43), and what a range of a file without a
  usable chunk table costs until phase 2a streams it (D44).
- IO-24 says that a file that counts no point and holds some gives a
  warning, and that a count that ends within a chunk of variable size gives
  one too. V73 is confirmed (D42), and its last case is what lasR does: an
  end of file, not `std::bad_alloc`.
- DM-14 counts offsets as whole steps apart within a tolerance that grows
  with them, where 10⁻⁶ of a step gave the warning of rounding to 23 % of
  the pairs of offsets near 9,400,000 in steps of 0.001; the error of a
  value that does not fit names the coordinate, not the stored integer.

The second pass of that review (2026-12-22) and the owner's answers changed:

- IO-29 reads a WAVEPACKET13 of version 2, the label that the encoder of
  `laz` gives LASzip's version 1, which lasR refuses, and keeps refusing
  the version 2 of LASzip's prototype (D47, V75, V76).
- IO-29 refuses LAZ files whose points carry more than 4,096 extra bytes,
  which lasR reads, and gives what a decompressor holds, for each thread
  (D48, V77).

The fuzz target of the LAZ reader (2026-12-22) changed:

- QR-8 gives the bounds of memory of the LAZ reader. The most measured, on the
  seeds, on the LAZ files of the tests and on the inputs that the first runs
  kept: 7.0 `n` above the 64 KiB of the models of the chunk table to list the
  units (8,193 chunks of one point, one more than a size at which the list
  grows), against 16 allowed; 3.2 MB to read, less the records, their columns
  and the models of extra bytes, for a chunk of format 10 that meets four
  scanner channels, against 6 MiB, which leaves room for a block of 1 MiB of
  records that are not kept and for a first step of 1 MiB for a layer whose
  size lies; 2.4 KB for each extra byte and channel, against 2,600 bytes.
- The target found that a LASzip record of 34 bytes that counts 65,535 items
  made `laz` ask for 512 KB before it read one: the count is checked against
  the length of the record first.
- The third pass of the review found the bound of opening thin for LAZ files
  of some hundred bytes whose counts disagree, 93 % of it held by one of 526
  bytes: opening a LAZ file has 128 KiB beside its 16 `n`, as listing the
  units has (`fuzz/seeds/laz_counts_disagree.laz`).

P1-6 part 1, signing and the credential chain of S3, was built against the
documentation of AWS and the source of GDAL 3.12.0, read on 2026-12-22. The
changes:

- IO-18 says what a signature covers and how long it holds.
- IO-19 says where the shared files are, which of two container variables
  goes first, what bounds each source, when credentials are renewed, and that
  a source that is set up and does not work is an error (D50).
  `AWS_EC2_METADATA_DISABLED` turns the probe off when it is true, not
  whenever it is set: AWS documents `false` as "Use IMDS to obtain
  credentials".
- IO-20 names `login_session`, the setting of `aws login`, and says where
  each setup is refused and when the keys of a profile are used (D51).
- IO-21 contradicted itself on custom endpoints, and did not say what an
  endpoint in the profile does, which region signs before the bucket has
  reported its own, or which words are yes and no. The owner settled the
  first two on 2026-12-22 (D53, D52), and confirmed D50.
- IO-4 says that the trace level of `ureq` shows signatures and credentials
  too, QR-8 lists the parsers of S3, and QR-12 what `serde_json` reads for it.
- V80 to V84 list where this differs from GDAL, through which lasR reads S3.
- The review ran the AWS command line and GDAL 3.8.4, the version that lasR
  uses in the reference image, against a local server, and read the AWS SDK
  for Go. The two versions of GDAL differ, and V80 to V84 and OQ-40 now say
  which does what. What they do with a source that is set up and does not
  work, for D50:

  | Case | AWS command line | SDK for Go | GDAL 3.8.4 | lasr-rs |
  |---|---|---|---|---|
  | One key alone in the environment | The ID alone: error; the secret alone: next source | Next source | The ID alone: next source; the secret alone: error | Error |
  | One key alone in a file | The ID alone: error; the secret alone: next source | Error | Next source | Error |
  | A profile that is named and missing | Error | Error | Next source | Error |
  | A file that a variable names and is missing | Next source | Next source | Next source | Error |
  | A damaged shared file | Error | Error | Reads on | Error |
  | A container endpoint that fails | Error | Error | Error | Error |
  | A role that gives no credentials | "No credentials" error | Not checked | Error | Error |

- After the review: a metadata service that gave a token and then falters is
  an error, where the run went on unsigned; IO-19 says that keys in the
  environment do not hide a shared file that cannot be used, since the region
  and the endpoint are read from it; no message shows what a variable or a
  file holds, where a container token put in the variable of its file was
  shown as a path; FIPS and dual-stack endpoints and the regions with domains
  of their own are refused by name.
- After the second review: `AWS_S3_ENDPOINT=s3.amazonaws.com` counts as an
  endpoint that is given, where the profile's was used with the keys of the
  environment, and `AWS_IGNORE_CONFIGURED_ENDPOINT_URLS=false` goes before the
  profile's setting, where a request signed with another store's keys went to
  AWS (D52); the settings of a role that is not named are refused by name.
- `AWS_EC2_METADATA_DISABLED`: the AWS command line and the SDKs for Go and
  Rust turn the service off for `true` alone, in any case, and still use it
  with `1`, `yes` or `on`. lasr-rs turns it off for these too, as it reads
  every other variable that is yes or no.
- Credentials that the metadata service gives after they have expired are an
  error; the SDK for Rust can go on with them during an outage of the service.
- QR-8 gives the budgets of the fuzz targets of the two parsers. The inputs
  that cost the most, from 1,000 bytes to 256 KiB (64 KiB for the JSON, the
  most its parser takes), in times the input: a shared file 123, sections
  with one setting that has one nested under it, 12 bytes of text for a node
  of each of two maps; the JSON 126, objects of one member with an empty name
  one in the other, 5 bytes for such a node. A node has room for eleven
  members whatever it holds; a file of settings alone costs 31. The parsers
  exist in every build, so that the targets link no TLS stack.

P1-6 part 2 opens S3 locations as byte sources, through the I/O scheduler.
The changes:

- IO-9 says that a credential endpoint that fails ends the reads without the
  retries of the scheduler, IO-15 how the refusals of S3 are read and what a
  416 of S3 means, and IO-17 what a 403 and a missing bucket are.
- IO-1 says that a range inside an object whose length is known never gives
  fewer bytes in silence. The review of this part found that a 416 of S3
  without the size gave none; the check sits where lengths are learned, and so
  also covers a 206 that ends early and gives no length, over plain HTTP too.
- IO-19 says what follows when S3 refuses credentials, and that a metadata
  service that a variable names must answer (D96).
- IO-21 says how the region that a bucket reports is learned, and that at S3
  itself it goes before one that is set (D98).
- An attempt at S3 (IO-9) is one request, and two more at most, sent within
  it: one for the region and one for new credentials. The counters of IO-13
  count them as requests and not as retries, for the host that the read
  names. The bound in time of an attempt (IO-8) grows by that of each, and by
  the 8 s that a container endpoint may take, the longest of the chain.
- A fuzz target reads the errors of S3 (QR-8). The text of S3's errors may
  hold what must not be shown, the session token in the canonical request of
  `SignatureDoesNotMatch` among it: the parser gives codes of its own list
  only, and a region is named in a message only when it is written as those
  of AWS are.
- The interoperability job runs Silo, the fork of MinIO, which publishes no
  image any more (D97). Run once on the development machine too, it accepted
  every signature, with a session token as well, ranges, merged ranges and a
  key with every kind of character among them, with the bucket in the path and
  in the host name, and refused a wrong secret, an unknown key, a token that is
  none, no signature and a clock an hour ahead with the codes that lasr-rs
  knows; it reported its region with 400 and the size of the object with 416.
  Its code for a token that is none, `InvalidTokenId`, was missing from the
  list. Two defects planted in the signer, a character not encoded and a range
  signed as another, were refused by it. What it cannot show is what only S3
  does: a region that a bucket reports at another host (301 and 307, D98),
  errors framed with chunks, and credentials that expire while requests are
  in flight, which the tests with fakes cover.

P1-10, first half, the reader of `.lax` files, compared the intervals it
selects with those LASlib selects in the reference image, and lasR's own runs
on 16 indexes that are damaged or do not fit their file. The changes:

- IO-48 says for which regions an index is asked and what it gives, which
  indexes are used, and what the records read must show. The two checks, of
  the index against the header and of the ends of its intervals against the
  points, are not in LASlib.
- V85 lists the points LASlib's selection can miss, which lasr-rs finds; for
  the regions lasR asks for the intervals are the same. V86 records what
  lasR does with an index that is damaged or that of another file: a failure,
  a hang, or points lost without a message.
- The owner answered OQ-43 on 2026-12-22 (D55): an index that is damaged or
  does not fit its file is ignored with a warning, as built. OQ-44 asks what
  an index means that the points show to be wrong; until it is answered the
  reader gives an error.
- The independent review found no lost point with 515 indexes that LASlib
  wrote for random files and some 24,700 regions, and ran the cases of V85
  that had only been read. It flipped every bit of three indexes: 531, 238
  and 198 flips passed the checks and lost points in silence in at least one
  of 144 regions, a 12 by 12 grid of the box. IO-48 now
  refuses a cell listed with one above it, which LASlib never writes, instead
  of selecting both; 112, 120 and 138 are left on that grid, 284, 133 and 185
  on one of 48 by 48. IO-48 also refuses a `.lax`
  that is not a regular file, which hung the reader when it was a pipe, or
  that is longer than an index can be, and says 999 records where it said
  1,000. OQ-44 counts what the check of the points sees, and what to do with
  the chunks finished before.
- QR-8 gives the budgets of memory of the fuzz target `lax`. They come from
  measuring every call on indexes of 8 to 256 KB with cells and intervals in
  every number around the powers of two at which lists grow, in both forms:

  | Call | Files made to cost the most | Allowed |
  |---|---|---|
  | Parsing and checking | 14.0: cells without interval, 12 bytes each | 20 |
  | The records of a region | 12.0: one cell of many intervals, 8 bytes each | 16 |

- The first hour of that target found one input, after 538,154 runs: a tree
  with an edge at the largest 32-bit number, whose middles are infinite, so
  that some cells were met by no region. No point can lie in such a cell. A
  tree with an edge beyond half that number is now malformed (IO-48).
- The second pass of the review planted two wrong choices of cells that the
  target did not see. It now asks for a point in some of the cells, whose
  boxes it computes from their numbers, and requires the intervals of that
  cell and no other: it finds both in its first runs.
- `main` now reads LAZ files, and so does a read through an index
  (`LasFile::read_candidates`): IO-48 says what that costs until the
  intervals are grouped by chunk.
- The bounded read of LAZ files, whose intervals must be grouped by chunk,
  comes with the second half.

The first half of work package P1-11 (2026-12-22) builds `lasr version` and
`lasr info` for what the catalog opens today, and the harness that measures
QR-1 and QR-2 on the readers:

- CL-1 and CL-2 say what `lasr info` and `lasr version` do where the text
  could be read two ways, asked as OQ-69 and OQ-70. CL-4 names the
  members of `linear_unit` and says what a VPC, an edge of Z that is no number
  and text that is not UTF-8 give. OQ-71 asks about extended records that
  cannot be listed.
- D100 says where the code of `lasr info` is, which section 3 does not.
- The command line is parsed with `lexopt`, as QR-12 lists it: version 0.3.2,
  MIT, no dependency of its own. `clap` 4.6, the usual alternative, would bring
  eleven crates, thirteen with its derive macros.
- `lasr help`, `--help` and `--version` are accepted beside the commands of
  section 9; `run` and `plan` are refused until phase 2a, with exit status 2.
- The catalog keeps the version and the point format of a file, and when it is
  asked, as `lasr info` asks, the headers of its records.
- No parser of external data is added, so no fuzz target is owed (QR-8).
- QR-1 and QR-2 were not measured then: `docs/benchmarks.md` gave the commands.

The review of that half (2026-12-22) and the owner's answers changed:

- D100 to D104 record the answers. CL-1 says what `lasr run` does with a
  missing file, CL-2 what standard output carries, CL-4 what the JSON will hold
  for the sources that cannot be read, once D104 is built.
- IO-4 covers a URL that lost its scheme, whose signature was printed with the
  local path it was taken for, and what stands for a port and is no number.
- The JSON of `lasr info` escapes the characters that act on a terminal, which
  the text already did.
- `lasr info` opened each file twice, and mixed two files when one took the
  place of the other between: it opens them once, through the catalog, whose
  bound on warnings now holds for those of extended records too.

The second pass of the review (2026-12-22) changed:

- IO-4 names a file that is there whole when it cannot be opened, where the
  first fix cut the names of files that a directory holds.
- CL-4 gives the names in `unreadable` the rule of the message, says which
  failures still end the command and that the totals are then short. OQ-90 asks
  about files that the command line names.

The second half of P1-11 (2026-12-23) builds D104, D150 and the answer to OQ-90,
D164:

- CL-4 says which sources are named as unreadable, an EPT dataset among them,
  and what still ends the command. On standard error a source is named
  before a message that does not hold its location, as that of S3 access.
- S3 access that is refused or not set up, a network that is not and a host that
  does not answer hide no other source. D167 and D168, the answers to OQ-127 and
  OQ-128, say the same of a directory, and give up a server that does not answer:
  IO-45 says what that is, and CL-4 what is named.
- The review found that one LAZ header with a count of 2^64 - 1 hid every other
  source: CL-4 gives a sum that is too large as null, and lists what ends the
  command whole. D170, the answer to OQ-129, counts a redirect to a server that
  does not answer, and D173 names a source whose header makes a reader panic.
  EN-43 says what is told of a panic: its text could show what IO-4 hides.
- The second look at it found that one answer released all files of a server
  that then went silent: IO-45 asks for about 3 at a time until one was read,
  which leaves nothing to the order of the answers. D180 and D181 say that a
  VPC is no file that its server gave, and that S3 buckets count apart. D186
  and D187, the answers to OQ-130 and OQ-131, count every failure that lasts
  after the retries, whatever the reason.
- `lasr info` opens the files of a VPC in one pass (IO-45), so that its warnings
  come in catalog order. It tells what S3 access passed over (D51, D98), which
  it did not.

The measurement of QR-1 and QR-2 on the readers (P1-11, 2026-12-23) met both
targets at every number of threads that decides (D182): the two requirements give
the figures beside the baselines, which stay those of phase 0 and P1-0.

P1-4, the LAS and LAZ writer, compared what it writes with the files of
lasR's corpus and had lasR, PDAL, `laszip` and `lasinfo` read 41 files it wrote
(2026-12-22). The changes:

- IO-31 adopts chunks of variable size for every format, which the three
  programs read, and bounds a run by its bytes too. What a thread holds still
  grows with the extra bytes of a LAZ file, whose encoder has models for each,
  up to the 4,096 of D48.
- IO-23 says where bytes without descriptor go, what becomes of names that
  are not UTF-8 or too long, and of more descriptors than a record holds
  (V90, V91, D60).
- IO-25 says that any colour asks for a format with colours (V92, D63),
  what happens to more points than a version counts (D61) and to more extra
  bytes than lasr-rs reads in a LAZ file (D48), and to a vertical part
  without a code (D62).
- IO-26 gives the revision of the key directory in a LAS file, and writes key
  records from extended records as ordinary ones.
- The deviation V29 of four corpus cases now names the counts by return of
  the header, which follow the return numbers lasR clamps.

The review of the writer (2026-12-22) checked 38 files field by field against
the standard and found what follows; the owner answered OQ-46 to OQ-49 (D60 to
D63) and decided D64:

- IO-23 refuses two attributes under one name: an attribute added after
  another of its name was removed was read with the bytes of a third, which
  the source had under that name too.
- IO-25 writes extra-bytes attributes in LAS 1.4 (D64, V93), and V94 records
  what lasR does with more points than a version counts.
- IO-31 says how a lost or misplaced run is noticed, and what a thread that
  compresses holds, where the text said that it did not follow the extra
  bytes.
- IO-26 says what becomes of a WKT of more than 100,000 bytes.
- OQ-85 to OQ-88 ask about four points where the writer follows lasR or an
  earlier decision and LAS 1.4 R15 says otherwise.

The second pass of that review found no fault in what is written; the owner
answered OQ-85 to OQ-88 (D65 to D68, 2026-12-22):

- IO-26 lists the bits of the global encoding: the WKT bit in every file of
  formats 6 to 8 (V95), the GPS time type in every version, and synthetic
  return numbers of a single source (V96), which DM-8 now carries.
- IO-23 says what becomes of the second of two attributes of one name when a
  stage removes the first.

P1-7, the COPC reader, read files of PDAL, of lasR's writer and of this
repository under rectangles, discs and depth limits, against what lasR and
PDAL read of them, a new step of the reference tooling (`run.sh copc`,
`tests/golden/copc`), and against each file decoded whole and tested. The
changes:

- IO-34 says how much larger than its cube a node is taken, what is checked
  of a hierarchy and when, and that a point outside its node is an error for
  a query of a region. Three of the differences are points that lasR and PDAL
  lose without a word (V113, V114, V116).
- IO-32 says what a file is whose info record is not the first (V117), IO-35
  that nodes at the limit reached through a page of their own are read, and
  IO-36 which pages a query loads.
- OQ-59 and OQ-60 asked what a damaged hierarchy means and how much of one a
  query checks.
- QR-8 gives the budget of the hierarchy. The most measured is 5.8 `n`, for
  4,017 pages of one entry each, and 5.1 `n` for 7,913 nodes of one byte of
  points each; the most of a file of less than 10,000 bytes is 7,696 bytes.
- An hour's fuzzing is left to the nightly job: 15 minutes of `copc_read` made
  81,582 runs without a finding. What it cannot be relied on to see in a run
  of minutes is a page that lists nodes of another: the tests of
  `hierarchy.rs` and the mutations of `tests/copc/hostile.rs` do.
- A node costs about 0.19 ms to decode whatever it holds, the decoder building
  its models: 38 microseconds a point for nodes of 5 points, 8.7 for 27, 0.8
  for 600, 0.4 from 10,000 (release, one thread, format 6, one run on a shared
  machine, not a benchmark). In a COPC file that PDAL made of 3 million points
  of the first benchmark tile, the 16 of 156 nodes below 1,000 points hold
  0.3 % of the points: small nodes cost nothing to speak of there.

The first review of P1-7 (2026-12-22) and the owner's answers changed:

- DM-23 says that units are selected for the region as the points will be read:
  the review read a file of steps of 0.01 into 0.25 and 1.0, and strips beside
  the plane between two nodes lost up to 78 of 753 points, some of them in no
  chunk at all. IO-34 adds half a step of the chunk's scale to the cubes.
- The first query loads and checks the whole hierarchy (D83, IO-33, IO-34,
  EN-14). A corner of the file of five depths, 7 nodes of 149 on the test
  server, took 2 requests and 2,848 bytes of pages before and takes 3 and 4,928
  now, the whole hierarchy; the 4 requests and 2,296 bytes of points are the
  same. Every later query reads nothing, waits for no other thread, and
  looks only at the nodes near its region: of a local file of 1,048,576 nodes
  the first query took 0.46 s and each later one, of 144 nodes, 28
  microseconds, where the review measured 0.56 s and 39 ms (one run each).
- IO-34 allows a point one stored step outside its node when it is decoded, as
  when nodes are selected, where it allowed two; refuses points outside their
  nodes only when the query left nodes out (D86); warns of a header whose box
  reaches beyond the cube; and bounds the pages at 256 MiB together, where a
  file of 8 KB with holes made the process ask for 8 GB.
- IO-36 says what a run that allows missing units does with pages, nodes and
  faults of the hierarchy (D84).
- V117 no longer says that lasR always warns.

The second review of P1-7 changed:

- IO-36 holds whichever call comes next: a query that allows no missing page
  used to load the hierarchy again, and the report of the missing pages was
  lost.
- IO-34 warns of nodes that lie beside the box of the header, which shows
  wrong cubes that the box alone does not; says what a hierarchy of 256 MiB
  costs; and tells one that is too large from one that is damaged (D87).

P1-7c (2026-12-23) closed a gap in D86 that the author of the EPT reader found:

- IO-34 asks for points outside their nodes over all the queries of a file. A
  read of the whole file warned of them, and a region asked of the same file
  next could be short in silence, since only the nodes that a query decoded
  were looked at. It also says what stays: a region asked first can be short.

P1-10, second half, reads LAZ files through an index with each chunk decoded
once. The changes:

- IO-48 says how the intervals of a query are grouped, what a read costs and
  holds, for a file with chunks and for one read as a sequential unit, where
  it gave the cost of reading each interval on its own.
- IO-48 applies DM-23 to the cells of the index: reading into another scale
  moves a point by up to half a step, and a cell counts as that much larger.
  Before, 123 of 1.56 million points that the regions of a test hold were
  not among the candidates. V87 records that lasR loses such points.
- The review found a point lost all the same when the offsets are a whole
  number of steps apart: only the scale and offset of the file leave the
  coordinates as they are. A selection that moves the points farther than the
  candidates were asked for is refused when the reads are made, also when
  there is none, and so is a read of another file. IO-48 gives the memory of
  a read as it was measured, and OQ-44 how late the error can come.
- Points of a unit decoded whole, for several queries or from a cache, can be
  checked against the index too.

P2a-2, conditions, reader flags, `head n` and metrics (2026-12-22), was built
against the source of lasR and of LASlib at the reference commit, and against
pipelines run in the reference image. The changes:

- The owner answered OQ-36 with (c): DM-3 says under which name an attribute
  named as an alias is read, and which name a file gets back; DM-5 that an
  alias always means its canonical attribute (D120, V155).
- DM-6 counts an attribute of opaque bytes among those that read as 0, and
  says that `count` reads none.
- FX-1 says what a value is, which texts are errors and what becomes of
  stored values that are not numbers; FX-3 that an absolute value is for
  metrics too, as lasR documents.
- FX-7 is the exact list that this phase had to fix, with the bounds of each
  flag and how flags combine; FX-8 that the other flags do not change the
  count.
- FX-10 splits a name at its last underscore and lets nothing follow a number,
  provisionally at first (OQ-23); FX-11 says what happens above 2^24
  points and with values that are not numbers.
- V150 to V156 record what lasR does otherwise. Two were met by comparing the
  results with the golden files: V154, whose point missing from
  `summarise_extrabytes_conditions` was laid to a median that rounds, and
  what V15 does to metrics of scan angles. V152 was read in the code, then
  run on a benchmark tile.
- OQ-80 to OQ-84 are new.
- QR-8 gives the budgets of the two targets, `filter_parse` and
  `metric_parse`. The inputs that cost the most, in times the input: a filter
  48, conditions of three letters; metrics 52 on 164 bytes and 47 on longer
  inputs, of attributes that are all different. Their first runs
  found that a message could quote 60 control characters as 300 characters of
  escapes; the limit counts the escapes now.

The review of P2a-2 and the owner's answers (2026-12-22) changed:

- FX-1: a condition whose attribute holds an operator or a character of one is
  an error (D124); the first version refused text after a number only, and let
  `Z < 10 & Z >= 5` keep every point, as lasR does. No condition is true for a
  value that is not a number (D121), where the first version did as lasR.
- FX-8 says how `-keep_every_nth` counts in octree sources (D122), FX-10 and
  FX-7 lose what was provisional (D123, D126), DM-9 says how attributes with
  generated names are matched (D125).
- DM-3: a generated name gives way to one that a descriptor of the file has,
  where the first version could displace a real attribute named
  `extrabytes_0`; one warning tells of the attributes named as aliases, where
  the fourth was the last named; D127.
- FX-12 says how an infinite result is written, and V157 what lasR does with
  infinite values stored in 32 bits. V46 said that large unsigned values
  become negative; they read as 0.
- `skew` and `kurt` of one point without a number are no-data, as FX-11 says.
- The fuzz targets work out what a filter keeps and a metric gives from the
  text of the input, flags, aliases and the split of names included, where
  they did so for conditions alone, from the text that the product wrote back.

Before the merge of P2a-2 (2026-12-22), a critique by an outside reviewer that
the owner passed on, and the writer of P1-4, changed:

- FX-11: `p100` of 2^24 + 1 values could miss the maximum, since the rank in 32
  bits rounded down; the ends are now taken as they are, and the rank of more
  than 2^24 values is computed in 64 bits. With 45,243,335 values the rank in
  32 bits is up to 2.3 values away (`p99`), and `median` of an even number of
  values gave one of the two in the middle. Up to 2^24 values nothing changes.
- IO-23: an attribute is written under the name it has in its file. Those that
  a reader found under one alias are all written under it (D120, D127), and
  one that a stage made under that name is refused beside them. PDAL 2.9 takes
  an extra-bytes attribute named `z` or `class` for its own dimension Z or
  Classification and shows its values there, in the source as in the copy
  (`tests/golden/written/alias.las`).

P1-5e gave every read of a whole object a maximum, after the reviews of the EPT
reader and of the remote catalog had each filled the memory from a server that
sends without end. The changes:

- IO-15 said that answers of any size are accepted. It says now that whoever
  reads a whole object says the most bytes that it takes, and what becomes of
  a longer one; EN-42 names the rule.
- A read cannot leave the number out: what is asked of an object is a range or
  the whole object with its maximum, one type (`Asked`) from the reader to the
  HTTP client, so that the compiler finds a read without one.
- Two kinds of file of a run are read whole so far, both local: a `.vpc`, and a
  `.lax`, whose maximum IO-48 had already, and which passes it on. The
  certificate bundles, read when the first remote location is opened, have one
  too.
- The owner chose the numbers (D109); V138 records that lasR has none.
- The review (2026-12-22) measured what a maximum an object leaves open. IO-11
  gives what a whole read of metadata holds, which was 3 N at its peak, and a
  copy kept for each maximum asked; it now moves the bytes it keeps. D135 bounds
  their sum, from P2a-4 on. IO-14 reserves for a whole object of unknown length
  what the mean of those received suggests, and counts what arrives beyond it; a
  length that a server claims beyond the maximum no longer holds other reads
  back (measured in the review: 40 reads for 3.28 s where 0.30 s was due).
- IO-15 also refuses chunks in an HTTP/1.0 answer, whose framing was taken for
  the object, and tells a cut body when the length of the object is known.
- The second look at P1-5e corrected the worst case in IO-14, which a server
  can reach from the start, and measured what the reservation costs large
  tiles.

P1-8, the EPT reader, was compared with lasR and PDAL in the reference image
on the fixtures and on some 25 copies of the synthetic dataset with one thing
changed, and with PDAL on 77 tiles of a public dataset written by Entwine
(point format 1 with an extra byte, 1,357,952 points: counts, extremes and
means of every attribute). The changes:

- IO-37 says what `ept.json` must hold, and what becomes of a member without
  meaning. IO-38 says which failures the search for the probe tile passes
  over. IO-39 says when a page cannot be read, and that pages and nodes are
  taken once. IO-40 grows the region by half a step, refuses tiles of other
  attributes, and says what the reader holds. IO-42 allows for a dataset that
  does not give its point count.
- V120 to V125 record what lasR does in these cases; OQ-62 to OQ-64 asked the
  owner to confirm three of the choices.
- QR-8 gives the bounds of memory of the two fuzz targets. The most measured:
  1.5 `n` for an `ept.json` whose WKT is all escapes, 61 `n` for the CRS of a
  WKT of one-digit values, 7.4 `n` for a page of 7,169 nodes, one more than a
  size at which the set of nodes grows, and 2 `n` to list them.

The review of P1-8 (2026-12-22) and the owner's answers changed:

- IO-39: a page that lists a node not below its own, or that does not count its
  own, cannot be read (D91). As first built, a region or a depth missed the
  points of the first kind of page without a word, as lasR does, and gave
  every point when the dataset was read whole.
- IO-38: the search for the probe tile stops after 16 tiles (D108, V139).
- IO-40 said that tiles wait in memory without a bound: the bound of IO-14
  holds for them, but for those in flight. It says what a remote hierarchy
  holds, and the longest file of each kind that is read (IO-15, V138, OQ-89).
- IO-40 selects the nodes for the scale that the points are read into, and
  grows a region by half a step of it beside the half step of D92. With the
  half step alone, a point that its writer and then the reader rounded was
  lost, and so were points read into the scale of another source. On the
  review's queries, most of which lie on the edges of cubes, both take 0.4 to
  4.5 % more tiles than the closed test.
- IO-37 passes over bounds outside the cube and codes of another authority
  with a warning, where they were taken or dropped without one. V126 records
  the refusal of bounds that are not a cube.
- D90 to D95 are the owner's answers on the choices of the first round.
- D131 to D133 are its answers on the second pass: the margin is a full step;
  IO-40 looks for points outside the cubes in every tile read, whose tolerance
  is that of the scale of the tile, a dataset with coarser tiles being refused
  otherwise; and IO-39 reads the hierarchy of a local dataset whole and compares
  its total. The cubes are open on the sides of the root cube, as those of COPC.
- QR-8: a page may hold 8 `n` where it had 16 `n`, under which a tree of its
  values passed; the sets of a walk no longer grow a step at a time.

The third pass (2026-12-23) found that a dataset known to be misplaced still
answered:

- IO-40 looks at all the queries of a dataset together. As built before, a read
  of everything warned that the points were not where the hierarchy says, and
  the region asked next gave 0 of its 10 points without an error, since only the
  tiles it read were looked at; and a tile opened for a query that left nothing
  out, then kept for one that did, was checked for the first. The other order is
  an error too: a region answered first, then a read of everything that finds
  the tile. What a run of several chunks gives no longer depends on which of
  them comes first.
- A node serves the dataset that gave it and cannot be changed; EN-14 loads
  only the hierarchy of a remote dataset by the region (D133).
- The owner answered on 2026-12-23 that tiles coarser than the probe tile keep
  their warning (D146), and that the whole hierarchy and the list of missing
  pages get a maximum (D147), which P1-8b builds.

P1-8b (2026-12-23) built D147 and D145 for EPT:

- IO-39 has a maximum for the nodes of all pages together, and IO-17 names 1,000
  missing pages and counts the rest, for COPC too. A local dataset that names
  8,388,591 pages that do not exist took 37 s and 1.1 GB with
  `--allow-missing`, where 2 million took 2.3 GB before. Whether a hierarchy is
  too large does not depend on the order in which its pages arrive: one that
  cannot be read does not count.
- An error of the run (IO-17, D145) ends a query of an EPT dataset and the
  search for its probe tile. As built before, refused credentials were a reason
  to try the next tile, up to 16, and the refusal of a page or a tile left it
  out. A point outside the cube of its node is an error of the run too
  (`Error::concerns_run`), since answers given before may be short (D132).
- The search for the probe tile could read pages without a limit but that of
  D147. OQ-110 asked, and the owner answered with 1,000 pages read and 16 left
  out (D157): IO-38 and IO-44.
- The review found that a dataset refused as too large still answered the
  queries that needed only pages read before, so that what a run gave depended
  on the order of its queries. The refusal now holds for the dataset, and ends
  the run (D159): IO-39 and EN-44.
- The missing tiles are named up to 1,000 and counted, as the pages are (D160):
  IO-17.
- A point of a COPC file outside its node ends the run too (D161): IO-34 and
  EN-44 say so, and P1-7d built it.
- The second pass of the review found that a tile listed as left out could still
  be given, to a chunk that had asked for it before, and the probe tile to any:
  IO-17 says that nobody gets it from then on. IO-39 no longer reads as if its
  figures were the worst case. Merged with the catalog of EPT datasets, a search
  that ends at a limit of pages shows no empty dataset (IO-44).

P1-7d (2026-12-23) built D161. A point of a COPC file outside the cube of its
node, once a query left nodes out, is an error of a kind of its own that ends the
run. IO-34 now says that the file is refused from then on, whatever is asked of
it: as first built, a query that left nothing out was still answered, and a sound
node still read. The message is the same in every order of the reads and the
queries, and says that what was read for a region before may lack points.

The critique of an outside reviewer of draft 5 (2026-12-22) found that a
merged file could hold GPS times of two encodings under one bit. The changes
of P1-4b:

- IO-27 refuses such a file (D137), and V97 records what lasR, `las2las` and
  PDAL do with two such files, `gps/week.las` and `gps/adjusted.las`.
- DM-8 says whether the points of a source have GPS times, without which the
  type says nothing.
- OQ-96 and OQ-97 ask about sources whose times are all 0 or whose header is
  wrong.

The owner answered on 2026-12-23: OQ-96 with (a) (D139), OQ-97 with (a) now
and (b) in P2a-7 (D140), and that a written attribute that PDAL takes for a
dimension of its own gets a warning (D141, IO-23). Which names those are was
run in the reference image and stands beside `taken_by_pdal` in `lasr-io`.

P2a-1, the pipeline model, its JSON and the result JSON (2026-12-22), started
phase 2a (D110). It was built against lasR's parser, its builders and the
`set_parameters` of each stage, and some 80 documents that lasR's builders do
not write were run in the reference image. The changes:

- EN-2 says what a generated identifier is, EN-3 what the constructors are,
  EN-8 what the messages say, and EN-50, new, what of a document written by
  hand is read and which values are refused.
- EN-9 says that a stage that wrote no file has no element, and how the text
  is laid out; FX-12 how numbers under 1e-4 and from 1e16 on are written, and
  which of two shortest forms equally near. The text written from the values
  of each golden result is that golden file byte for byte, the
  densities computed again from the counts and the area; the numbers equal
  Python's `repr`, which the driver writes, on 199,776 random `f64`.
- V140 to V148 list where the reader and the result differ from lasR's, and
  OQ-75 to OQ-79 asked the owner about them.
- The independent review (2026-12-22) found that lasR's builders do write
  some of the values that were said to be written by hand only. OQ-75 now
  tells the two kinds apart, each made in R and run in the reference image,
  and `ncores` 0 is every thread available, as in lasR (EN-6). EN-50 says
  which lists must be arrays and names every value that is refused, and
  V147 and V148 are new. The owner answered on the same day: a stage object
  may be used twice (D111, EN-2), a filter that a stage would ignore is an
  error (D112), and OQ-75 to OQ-78 are settled (D113 to D116).
- QR-8 gives the bounds of memory of the fuzz target `pipeline_read`. The
  most measured, on documents of 4 KB to 256 KiB made to cost the most, in
  times the input: 26.2, a list of files whose names have one letter, 4 bytes
  of text for a location of 104 bytes; 11.0, stages of 20 bytes; 10.7,
  circles; 10.3, keys that nothing reads, each a node of a map; 8.0, empty
  texts of a filter. The elements of a list are counted before room is made
  for them: a list that grows took 32. A run of the target on the
  development machine found that the count took in elements that are no file,
  2 bytes of text for 104: it stops at the first that is wrong
  (`fuzz/seeds/refused_files.pipeline`).
- The parsers of filters and metrics (P2a-2) are behind the pipeline. The most
  measured, in times the document: conditions 17.8, `e>1` many times; 22.2
  when all but the first are wrong; a flag with a long list, `-keep_point_source
  1 1 1 ...`, 25.0; metrics 29.1, those of 513 attributes that are all
  different. The parsers make room for their lists at once: with lists that
  grew, conditions took 38 and metrics 33.4. Two seeds of 8,193 elements, one
  more than a power of two, go over the budget then.
- The second pass of the review found that a name was cut to 60 characters
  before its escapes were made, up to 10 characters each, so that a message
  could take 600. Names are cut by one function now, that of filters and
  metrics, which counts the escapes, and EN-8 gives the limit of a message.
  The longest of a test that puts long texts in the place of every key and
  text is 347 characters.

The second part of work package P1-9 (2026-12-22) reads remote catalogs:

- IO-45 says how the headers of remote files are read in parallel, why the
  catalog and its error do not depend on the order of the answers, what is
  held, and what each kind of file and of VPC costs in requests, each a test
  against the counters of IO-13 and what the test server saw.
- IO-43 takes remote files and remote VPC files (V108) and refuses a remote
  directory. S3 locations go the same way, to the byte sources, which refuse
  them until P1-6. An `ept.json` waits for the third part.
- IO-11 lets the catalog drop what it read of a header (D74), IO-41 keeps the
  URL given as the base of a redirected VPC (D105), and IO-46 refuses `s3://`
  in a VPC read over HTTP (D106): the owner answered OQ-72 to OQ-74.
- The review of it: a known error no longer waits for files after it, where a
  stalled one held it for up to 3 minutes; the names in a remote VPC are
  encoded, where `tile#1.las` asked for another file (D107); the message for
  a remote input that is no file by its path says how files are told.
- `docs/benchmarks.md` has what a catalog of remote headers takes under the
  rule of IO-6, a case for the choice of P1-5c (OQ-38).

The review of the maximum of whole objects found that ranges whose length a
file gives were not bounded: IO-33 now limits what is read of records and of
a chunk table, whatever a header or a server claims (OQ-92).
The space between the last record and the points is no longer read.

The second pass of that review measured what the limits left out. The windows
around the headers of extended records were all kept until a file was read,
and a chunk table of 3.3 KB was decoded into 269 MB to choose between two point
counts: the first are now dropped as they are passed, the second is counted.
IO-33 has lower limits and what a header holds, more extended records than the
limit are a warning, and IO-45 says what reads nobody waits for cost until the
scheduler drops them. IO-46 no longer encodes what stands before the path of a
full URL, where a password with a `%` was changed, and encodes brackets. The
owner answered OQ-54 for remote VPC files (D107) and OQ-92 (D134).

A critique by an outside reviewer found that a count written with a point or an
exponent was read through an `f64`: IO-46 now reads its digits. Then the branch
took in S3, the maximum of a whole object, COPC and `lasr info`:

- A remote `.vpc` has the maximum of IO-15 (D109), whose error names the
  setting and says that the file can be downloaded.
- S3 files and VPC files are read as other remote ones, and an `s3://` name is
  followed in a VPC of this machine or one read from S3 (D106). There it is a
  location of IO-2 and not a URL: a name that holds `#` or `?` is refused
  (until D153).
- IO-45: a cancel or a panic of the scheduler while headers are read ends the
  catalog with that error (`Error::ended_run`).

The third part of P1-9 (2026-12-23) makes an EPT dataset the source of a run:

- IO-43 says what an `ept.json` in a directory or beside other inputs is, each
  run through lasR; IO-44 which dataset is empty (D151); IO-45 what opening
  one costs; IO-47 what the catalog keeps of it.
- lasR and PDAL were run on a VPC that lists an `ept.json` (D152): it stays
  refused.
- `lasr info` prints datasets (CL-4): a count that `ept.json` does not give is
  `null`.
- IO-37: a WKT in `ept.json` that is too long to be parsed is now told, as D75
  says for every WKT.
- The second review of the remote catalog: the records of a header were copied
  to look for its CRS, which took twice what IO-33 said, and a CRS kept every
  repeated key record, 4 MB a file; a panic of a thread that reads headers did
  not end the reading, and now is an error that names the file; a signed and an
  unsigned read of one object on S3 could get one answer (IO-11); a copy of a
  file with more than 1,000 extended records lacks the others, which IO-23 and
  the warning now say. The files of a remote VPC share its query string.
- The owner answered OQ-99, OQ-101 and OQ-102 (D151 to D153): a `#` in the
  name of an object of S3 in a VPC is part of the name.
- The review of it: the warnings of the probe tile came only once its points
  were read, and now with the catalog (IO-47); a panic while a dataset is opened
  names the `ept.json` or the tile (EN-43), and nothing is left out for a panic
  of a reader (EN-44); the error of a dataset without a probe tile says which
  pages were left out (IO-38); and what may be a password is not shown of a
  refused name on S3 (IO-46).
- The owner answered OQ-106 (D155): of several GeoTIFF key directories the first
  stays the CRS, and a later one that disagrees is a warning (DM-35, IO-24,
  V165). D153 holds for full S3 locations, and one that is typed takes no `#`
  (D156, IO-2).

P1-9d (2026-12-23) checks the memory of hostile headers in tests, where it was
measured by hand. The figures for headers of empty records hold; those of a
catalog that keeps the list of the records were of short names and are higher
(IO-33). The worst header was not among those measured: one of extra-bytes
descriptors took 32 MB and not 11. The owner answered OQ-125 (D166): the
limit of 1 MiB for descriptors holds for variable-length records too, a copy
keeps those that were not read (DM-3, IO-23), and the figures of IO-33 are lower
again. Building it found that descriptors after an extended record too long to
be read were taken for its own: they are no longer used. The review found that
files merged into one gave the bytes of the second the names of the first,
which a schema no longer tells apart: such names are dropped (D174, DM-9,
IO-23). It found too that the figures of memory held only with a setting of
glibc: IO-33 has those of the program as it runs, which the owner accepted
(D175), and a header that takes more than those measured before.
Its last pass changed DM-9 for sources whose extra bytes differ: a typed
attribute is converted only where no value can change (D184), and opaque bytes
of another type are refused whatever their width, where fewer of them would
have been filled up with zeros and read as the type of the first source.

An outside critique of draft 5 (2026-12-22), which the owner asked to have
checked and applied, changed before any of it was built (D136, D138):

- DM-14 rounds the points of a source into the scale of the chunk, and DM-21
  and DM-23 tested the rounded coordinates, so that a point near an edge had two
  owners, or none, when the chunks on its two sides had different scales. The
  source's coordinate now decides, in DM-16, DM-23 and DM-29. The cell of a
  raster had to follow: with the owner alone changed, a point could still be in
  one cell for one chunk and in the next for another, and be lost where each
  writes the cell in which it does not see it. The half step that IO-34 adds to
  a cube is now a margin.
- FX-15 counted the buffer of a window from the core region, and the cells a
  chunk writes reach beyond it. The larger of the two lengths became their sum.
  An edge on a cell line is no exception: with the rounding of DM-28 the chunk
  west of it writes the column east of it, so that the rule before was wrong
  there too, since the lower chunk's value is kept. lasR keeps the later chunk's
  there and is right.
- lasR has both defects (V160, V161), recorded by `summarise_scales_chunks`,
  `rasterize_scales_chunks` and `rasterize_window_chunks`, with
  `rasterize_window_whole` for the raster in one chunk, on new fixtures
  (`edges/scales`, `edges/window.las`). `run.sh cells` computes windows now, by
  FX-15, and finds lasR's cells in the two rasters made in one chunk.
- A simulation along one axis, 20,000 random sets of 60 points of three scales
  cut at random edges, on X and on Y: with the rules as they were, 5,508 sets
  had a point of no or of two owners and 16,991 a raster unlike that of one
  chunk; with D136 alone 0 and 11,014; with both 0 and 0.
- OQ-94 asks about the cells at the rim of a circle.

The review of these changes (2026-12-22) found the two decisions right and the
text around them too wide:

- DM-30 and EN-27 said different things of the cells a chunk writes, and the
  cell of a point on a south edge was written by none where no neighbour lies
  beyond. DM-30 now says it for the metrics that stream and for the others. In
  a model on two axes of 700 random catalogs, 194 of them with a window equal
  to the cell, 89 rasters made by file differed before and none after. The
  simulation above had one axis and chunks without gaps, and could not show it.
- A run in several chunks is not always one in a single chunk: DM-32 names what
  differs, and OQ-95 asks about the cells that only a window reaches.
- The units read are without end on outer edges (DM-23); a point can have no
  owner in a square that was left out (DM-24, OQ-98); the need has a tolerance
  (EN-15); and the coordinate of an EPT source, a shared edge and "intersects"
  are defined (DM-16, DM-21, DM-18).
- New fixtures: the pair of two scales along Y, points on the edges, and three
  tiles around an empty corner, also at negative coordinates, with eight cases.

The owner's answers (D142 to D144) and the second pass of the review
(2026-12-22) changed:

- A chunk writes the cells that only a window reaches (DM-30, V162), with a
  buffer of `2h + res` for merged rasters (FX-15). In 1,599 more random
  catalogs of the reviewer, with files that overlap and windows of any size,
  no raster differed from that of one chunk. A split rectangle keeps to the
  cells of the whole one, and `independent_files` to those of its own region.
- FX-15 truncated towards zero, as lasR's code does, but lasR's grid has the
  cells of the buffer around it: on the grid of the raster, points of the
  buffer of a query fell into its first column. It takes the floor now, which
  changes nothing for a point inside the grid. Found with
  `rasterize_l_shape_window_queries`, whose cells are then lasR's.
- DM-24 names both ways for a point to have no owner, and each point is counted
  once; DM-31 masks the metrics that stream too; DM-32 names what works by
  chunk; DM-33 says what the files of chunks can lack, as in lasR, and OQ-22
  has an option for it.
- Five cases more, and a pair of files with points outside a header box
  (`edges/strays`).

The last pass of the review of D136 to D144 (2026-12-23) corrected the text:

- DM-29 put a point of the buffer that lies on the outer line of the raster of a
  query into its last row, which lasR does not. The rule for the outer edges now
  holds for the points of the query only. Limited to core points instead, a
  split rectangle would differ from the whole one in 122 of 5,221 random runs.
  `rasterize_l_shape_query_edge` records lasR's cell, 36.5 and not 48.4.
- With `independent_files`, the few edge points that a chunk puts into a cell of
  its closed box replaced a fuller value of the neighbour in 97 of 3,000 random
  catalogs, and in 1,415 such a cell was written by no other chunk. DM-32 ranks
  the cells instead of leaving them out.
- The chunks of `summarise_strays_chunks` hold 16 and 18 points, in this order.

P1-5g lets the scheduler drop metadata that nobody waits for (2026-12-23):

- IO-11 says when a request is withdrawn, what happens to one in flight, and
  what a reader gets that comes meanwhile; IO-6 and IO-9 say that dropping is no
  failure and that such a request is not retried. One in flight ends by itself
  (D169, the answer of the owner to OQ-120).
- IO-45: the catalog gives up the reads of the files after the one at fault as
  soon as it knows it, where the queued ones kept their places before.
  `docs/benchmarks.md` has the requests and the time that this saves.
- From the review of the rule of the limit: IO-6 names D148 and the case in
  which it costs time.
- 5.2 says when a cancel ends a request on Windows, where a blocked read is not
  woken by the shutdown of its socket: the text promised "at once" everywhere,
  and the tests did not show it, since their server closes when the client
  does. It stays so (D177, the answer of the owner to OQ-121).

P1-5h: what a source learns without a request of its own (2026-12-23):

- IO-11 says that a source which joins a request, or is served from what is
  kept, learns the length of the object. It did not, so that a catalog took a
  LAS file that was cut short for a whole one when another reader had asked for
  its header, or a catalog that failed had left it in flight. The rule was not
  written.
- A whole object kept from an answer that did not say its length gives way to
  one that says it: cut short, it was given to every later source. What is kept
  of an object of another length is passed over also when it is longer than the
  read takes, where the read failed.

P1-9e: a file that is cut short (2026-12-23):

- IO-24 has a warning for it (D178), where the reader said nothing before its
  points were read, and says what does not show a cut. CL-4 says that `lasr
  info` tells it.
- The review found that IO-24 promised a warning or an error with the points
  where none came: a file cut in its extended records was read by a run without
  a word. It is warned of too, and so is a COPC file. The text names a damaged
  offset beside a broken download, and IO-29 keeps its own warning, which says
  that the points are read as one unit.
- 5.2, IO-45 and OQ-121 say what a cancelled run keeps on Windows, for each
  request in flight (D177).

P1-12 closes the texts of phase 1 (2026-12-23):

- IO-33 and IO-48 speak of no setting any more (D183), EN-42 names the gap that
  is left, point data, and QR-8 the two fuzz targets of EPT.
- DM-9 and IO-40 say what opaque bytes of merged files must have in common
  (D185, the answer to OQ-126), which P2a-4 builds. OQ-54 is answered for a VPC
  that is not read over HTTP (D188).
- From the last reviews: IO-24 says of which cuts nothing is told, and when the
  reader of COPC reads a file that is warned of; IO-45 that only a refusal of
  S3 counts as an answer that is not finished; and IO-4 that the `Debug` of a
  location shows no secret, which that of a local path did.

Phase 1 ended on 2026-12-24 (D189), without the owner's read of a private S3
bucket, which is still to come (section P1-6 of `docs/benchmarks.md`).

Phase 2a was cut into parts on 2026-12-24 (plan, section 6), and three questions
that its packages need were answered: OQ-53
(D190, the box of a VPC stands, IO-47), OQ-44 (D191, an index found wrong ends
the run, IO-48, EN-44) and OQ-15 (D192, the chunks that count in the area, ST-3,
EN-46).

P2a-4c, what the I/O layer keeps and how far it reads ahead (2026-12-24):

- IO-11: what is kept of metadata has its limit, and the readers of EPT and COPC
  give the text of a page back once it is parsed. A COPC file whose hierarchy
  could not be read to its end goes on with the pages that are missing, where it
  read them all again. A second opening of an EPT dataset in one run asks for its
  `ept.json` and pages again, and one of a COPC file for its pages.
- IO-12: the cache of read units, `Units`, with what is dropped first, when it is
  asked for again, and what becomes of units that fail or that nobody needs.
- IO-14 orders requests by chunk, counts bytes until they are decoded, and stops
  requests when too much arrives. The one request that passes the limit is that
  of a reader that waits, and no longer one of each batch that holds nothing.
  Point data that nobody waits for is withdrawn at once and not as its turn
  comes. IO-13 counts the attempts stopped.
- EN-23 names what is reserved, and EN-42 the longest unit, which COPC keeps to.

P2a-4a, the schema of a chunk of several sources (2026-12-24):

- `lasr_io::chunk_schema` builds DM-9 and the conversion of DM-14, from the
  schemas of the catalog, and IO-40 compares what descriptors say of opaque
  bytes (D185).
- DM-9 says what holds for a source that only fills the buffer (D193, OQ-146)
  and for attributes that are not read (D194, OQ-147), that extra bytes without
  a name need a place in the first source, and which scales of a descriptor are
  compared.
- The chunks of a merged file are read in the schema of chunk 0 (D195, OQ-148).
  D196 and D197 settle two rare cases of undocumented bytes and of names
  (OQ-149, OQ-150).

P2a-3a, the chunks and the owner of a point (2026-12-24):

- DM-17 says which index a chunk by file has beside sources flagged `noprocess`
  (OQ-142), DM-18 how near the centre of a square a file must be to name it, as
  in lasR, and DM-19 that queries ignore `noprocess` too.
- DM-18 and EN-12 have a limit of 1,000,000 chunks (OQ-141).
- DM-24 speaks of queries, which can lose a point as a grid can (OQ-145).
- EN-12 says which lines cut a chunk, what a rectangle over several sources does
  (OQ-143) and which index the pieces have (OQ-144). EN-24, EN-30 and DM-32 go by
  the place of a chunk in the order, since an index can be that of several
  pieces, and EN-41 by the index and the number of the piece.
- EN-15: its tolerance decides which points are kept, and not which chunks there
  are.
- From the review: V201, squares that lasR rounds; DM-19, the rounding of the box
  of a disc, whose test accepted points of its rim that no chunk read; and one
  rule for a query whose core region is empty, in EN-34, EN-46 and EN-47
  (D203).
- OQ-141 to OQ-145 are answered (D198 to D202).
- DM-9 goes by DM-21: a source whose box only touches the edge that a square
  leaves to the next one gives it buffer points alone. DM-19 says that a chunk
  with an empty core region can own points, those outside the box of their
  source.

P2a-5a: output files, and the types of the report and the logs (2026-12-24):

- EN-34 says what the name of a chunk may do in the name of a file, EN-35 which
  paths are one file, by path and by the identity that the disk gives, what else
  is refused and what is not found, EN-36 what becomes of links and permissions,
  EN-37 the temporary name and the directory of scratch files, and EN-39 what a
  killed process leaves.
- EN-48 says when the progress file is 100, also with chunks that failed, and
  what a log that fails does; EN-49 bounds the lists of the report, and adds
  the warnings and the partial outputs.
- IO-52 refuses an output of `write_las` that is neither LAS nor LAZ (D204).
- New: V226 to V230. OQ-166 to OQ-168 are answered (D204 to D206), and D207
  settles when the progress is 100.

P2a-6a: what a stage says of itself, and what the point stages do to one point
cloud (2026-12-24):

- DM-37 says which WKT `set_crs` refuses, that a code beside a WKT need not be
  in the table, and when it warns of a WKT without a code of its own (D209).
- DM-6 says when naming an attribute that is not there is an error (D166), and
  D210 says how far that goes.
- ST-4 says what sets a flag and that opaque bytes cannot be edited, ST-5 that
  an alias is refused whatever the points have (V231, D211), and ST-7 that `add_rgb`
  adds the missing ones of the three (V232).
- EN-12 names two more things that prevent the automatic split, `head n` and a
  merged file with buffers, and ST-2 says how often `info` prints (D208).
- The corpus names V17 for the two flags that lasR clears with `Withheld` in
  `remove_attributes`, which its header had left out.

P2a-4d reads a LAZ file without a usable chunk table in one pass (2026-12-24):

- IO-29 describes the cursor of D44, what it holds and what it asks for; EN-27
  is now true of such a file, and IO-48 of a query through an index on one.
- EN-42 bounds what a chunk table makes the reader ask for, and IO-33 what the
  list of the chunks takes, which it gave without the units (D217).
- IO-33 says what the catalog keeps of a header for the reader of the points,
  the second step of D74 (D218). The schema of a file is no longer copied for
  the catalog, which lowers the figures of headers with many descriptors, by up
  to 4 MB; the table of the resident memory was measured before that.

P2a-4b, the pool, the coordinators, admission, the ordered sink and `platform`
(2026-12-24), in `lasr_engine::runner` and `lasr_engine::platform`:

- EN-43 says which error is the first: the one that a single thread would meet.
  The first in time would change from run to run. It costs the time that the
  chunks before the failed one still take, as IO-45 has it for the files of a
  catalog. EN-45 says what a signal does, at once, and what later ones do, and
  CL-1 has an exit status for each.
- EN-22 takes from the limit of a control group what the group holds.
- EN-24 bounds the chunks that run at once and says when an estimate is asked
  for and what a refused thread does, EN-25 gives a warning for the first chunk
  that is too large and one for all of them, EN-28 says which peak is reported,
  and EN-30 why the producer that is waited for is never held back.
- EN-37: a spill file has no name. It is a scratch file of P2a-5a.
- OQ-151 to OQ-155 are answered (D212 to D216): failed chunks in merged
  outputs, panics with `--keep-going`, the numbers of the runner, control groups
  that others share, and the signals beside the interrupt.
- `rayon`, `libc` and `windows-sys`, which QR-12 lists, are dependencies of
  `lasr-engine` now; `windows-sys` in version 0.52, the one that the TLS of
  `lasr-io` brings.

P2a-4g, more local files than the process may open (2026-12-24), in
`lasr_io::LocalFile`:

- IO-5 bounds the local files that are open, says which is closed, who waits, what
  happens when the system gives fewer, and that a file that changed since it was
  opened is an error at its next read, whether it was closed or not. IO-1 and
  IO-17 name the errors. A `.lax` file that changes while it is read is not used,
  with a warning (IO-48).
- New: OQ-188 to OQ-190, answered by D230 to D232.

P2a-4e, a remote file that was replaced, and the replay of the remote benchmark
query (2026-12-24):

- IO-1 says how an object that another of the same length took the place of is
  told, by its `ETag`, its `Last-Modified` and its first 64 KiB (D219), and what
  the rule does not see. IO-33 says what the catalog keeps for it, IO-11 what the
  ranges kept of an older file serve, IO-17 that the run ends, and IO-40 what
  holds for a dataset of EPT. D228 and D229 say how often and how much is
  read again. After the review: first bytes that another server sent decide
  nothing, equal strong tags decide alone, the tag and the date are let go of
  apart, and a file that may have been written again gives a warning. IO-8 says
  how long all this can take. After the second look: servers that do not agree
  are a failure that may pass (IO-9), and caches are asked for what their server
  has.
- QR-4 has the figures measured on the reads alone, and those without a shared
  cache for chunks with buffers beside those without.

P2a-3b, read plans: what a run reads, decided before it reads points
(2026-12-24):

- EN-11 says that an attribute a stage writes is read, and what is not used of
  buffer points.
- EN-13 says what the footprint of a unit is, that the estimate of a plain file
  is no more than is decoded, and that units are listed for some chunks at a
  time (OQ-176).
- DM-12 says when a chunk of an octree source is looked at (OQ-179), and IO-49
  that an uncompressed file is read in pieces (OQ-178).
- IO-29 bounds the units of a LAZ file of very many chunks, of which an index
  beside it chooses whole ones (IO-48): 10,000,000 chunks of a point took 4.1 GB
  in a window. EN-13 says what is estimated where a share cannot be told and of
  a sequential unit, and EN-10 which errors come later.
- An index found wrong ends the run, as D191 says (EN-44).
- New: OQ-176 to OQ-179, answered by D224 to D227.

P2a-8a, `lasr plan` and the command line of `lasr run` (2026-12-24):

- EN-17 says what `lasr plan` does and gives the members of its JSON; `--json`
  is in the usage of section 9 (OQ-206).
- Section 9 says how values are given, which options exclude each other, the
  defaults and limits of `--threads`, `--memory` and `--io-concurrency` (OQ-205,
  OQ-208), and that the pipeline is a local file or a pipe.
- CL-1: a signal goes before every other status, and ends the program at once
  while a run is planned. CL-2: a value that an option cannot take is not repeated.
- EN-10 says that no check tells whether an output can be written, and EN-14 how
  the cost of a hierarchy is reported.
- New: OQ-205 to OQ-208, answered by D233 to D236.

P3b-1, the triangulation of a cloud (2026-12-24), in `lasr_algo::delaunay` and
`lasr_algo::plane`:

- New: 8.4 with AL-1 to AL-5; V318; OQ-274 to OQ-276, answered by D281 to D283.
- QR-13 says what the triangulation is a port of and what its tests compute on;
  `robust` is no longer a dependency of the product (QR-12).

P2a-7a, what `write_las` writes, before it is a stage of the engine
(2026-12-24), in `lasr_engine::write_las`:

- IO-27 names the key `gps_time_type` of D140, which appendix B has, and says
  what the encoding of times is that a stage sets.
- IO-23: the minimum, the maximum and the no-data value of an attribute whose
  values a stage wrote are cleared in copied descriptors too. The warnings of an
  attribute that comes back and of names that PDAL takes for its own (D141) are
  given, once for a run.
- IO-25: a file that may receive more points than an old version counts is LAS
  1.4 by the counts of the catalog (D61).
- IO-26 says what becomes of several GeoTIFF key directories, of which a copy
  kept the first alone when one was in an extended record.
- ST-9 says which files are written without a point, and V253 and V254 what lasR
  does. After the review: a merged file without a point is not written when
  chunks failed.
- After the review: DM-14 says when a source too far for the scale of the first
  is refused before a point is read. The plan of the run lets sources of both
  encodings into the file of a stage with `gps_time_type`, as IO-27 says.
- D212 is built for LAS and LAZ: the merged file of a run that keeps going is, to
  the last byte, that of the chunks that did not fail.
- New: OQ-199 to OQ-201, answered by D237 to D239.

P3b-2, the triangulation to which points are added one by one (2026-12-24), in
`lasr_algo::delaunay::incremental`:

- New: AL-6 to AL-8; V321 to V324; OQ-279 to OQ-281.
- QR-13 names it.

P3-0, the packages of phase 3 and what was measured for them (2026-12-24):

- New: 8.3 with ST-10 to ST-20, what the stages of phase 3 need of a run beyond
  their kernels; V295 to V304, V335 and V336; OQ-249 to OQ-258, answered by D249
  to D258. OQ-8 and OQ-9 are answered by D259 and D260.
- EN-29 names `filter_grid` as a third exception, and IO-59 reads one band of
  several.
- QR-13 says which rule decides four points on one circle and why the
  triangulation ends. OQ-8 has the comparison with `spade`, which left the table
  of QR-12, and a recommendation. OQ-9 has what a cache of edge strips would
  save; 5.9 no longer promises it.
- `docs/benchmarks.md` has the figures, `spikes/` the programs.

P2a-7a, what `write_las` writes, before it is a stage of the engine
(2026-12-24), in `lasr_engine::write_las`:

- IO-27 names the key `gps_time_type` of D140, which appendix B has, and says
  what the encoding of times is that a stage sets.
- IO-23: the minimum, the maximum and the no-data value of an attribute whose
  values a stage wrote are cleared in copied descriptors too. The warnings of an
  attribute that comes back and of names that PDAL takes for its own (D141) are
  given, once for a run.
- IO-25: a file that may receive more points than an old version counts is LAS
  1.4 by the counts of the catalog (D61).
- IO-26 says what becomes of several GeoTIFF key directories, of which a copy
  kept the first alone when one was in an extended record.
- ST-9 says which files are written without a point, and V253 and V254 what lasR
  does. After the review: a merged file without a point is not written when
  chunks failed.
- After the review: DM-14 says when a source too far for the scale of the first
  is refused before a point is read. The plan of the run lets sources of both
  encodings into the file of a stage with `gps_time_type`, as IO-27 says.
- D212 is built for LAS and LAZ: the merged file of a run that keeps going is, to
  the last byte, that of the chunks that did not fail.
- New: OQ-199 to OQ-201, answered by D237 to D239.

P3b-3b, the kernel of `spikefree` (2026-12-24), in `lasr_algo::spikefree`:

- New: AL-9; V339 to V341; OQ-302 to OQ-304, answered by D306 to D308; D325.
- ST-16 follows D306 to D308 and D325, and the table before ST-10 has the need
  of D307.

P3c-3b, the kernel of `classify_with_ptd` (2026-12-24), in `lasr_algo::ptd`:

- New: AL-10; V343 to V345; OQ-306, answered by D320.

P2a-7a, what `write_las` writes, before it is a stage of the engine
(2026-12-24), in `lasr_engine::write_las`:

- IO-27 names the key `gps_time_type` of D140, which appendix B has, and says
  what the encoding of times is that a stage sets.
- IO-23: the minimum, the maximum and the no-data value of an attribute whose
  values a stage wrote are cleared in copied descriptors too. The warnings of an
  attribute that comes back and of names that PDAL takes for its own (D141) are
  given, once for a run.
- IO-25: a file that may receive more points than an old version counts is LAS
  1.4 by the counts of the catalog (D61).
- IO-26 says what becomes of several GeoTIFF key directories, of which a copy
  kept the first alone when one was in an extended record.
- ST-9 says which files are written without a point, and V253 and V254 what lasR
  does. After the review: a merged file without a point is not written when
  chunks failed.
- After the review: DM-14 says when a source too far for the scale of the first
  is refused before a point is read. The plan of the run lets sources of both
  encodings into the file of a stage with `gps_time_type`, as IO-27 says.
- D212 is built for LAS and LAZ: the merged file of a run that keeps going is, to
  the last byte, that of the chunks that did not fail.
- New: OQ-199 to OQ-201, answered by D237 to D239.

P2a-4f, loaded and streaming runs (2026-12-24), in `lasr_engine::run`:

- EN-24 says when an estimate is made again, and what a chunk counts that keeps
  more than was estimated. EN-26 says how many units are in work at once. The
  warning of EN-25 goes by the estimate at the start of the chunk, so that it can
  depend on what the chunks before it have shown by then.
- IO-12 and IO-50: units of every kind are decoded once for the chunks that share
  them, not plain files alone, within a bound.
- DM-24 counts a point beyond half a stored step outside its box, since a header
  is often written with other roundings.
- The unit of a file without a usable chunk table goes to the stages in batches
  of 262,144 points, and the records of an uncompressed piece in batches of 64
  MiB. The points do not depend on these numbers. What is drawn at random for a
  batch does (EN-41).
- A page of a remote EPT hierarchy that is damaged or not there is asked for once
  in a run, as other metadata is (IO-11).
- D223: a run stays within its budget by what the system reports, without a
  setting of the allocator, unless a chunk is too large for it (EN-25). The
  benchmark tiles by a grid of 250 m, loaded, with 8 threads, took 952 MiB of
  1,024, 1,536 of 2,048 and 1,978 of 4,096. What glibc keeps is some 300 MiB of
  that. With chunks that do not fit, a run took 798 MiB of 512, with the
  warning. A test on one of the tiles holds four runs to 15 %.
- QR-4 through the engine: the remote benchmark query, from its recording, in 1,
  16 and 64 chunks with 20 m of buffer asked for each of its 1,592 tiles once
  and decoded it once.
- EN-43 says what a chunk fails by when it decodes for others.
- New: OQ-191 to OQ-193, answered by D240 to D242.

P3b-3a, `focal` and `pit_fill` as functions of a raster (2026-12-24), in
`lasr_algo::focal` and `lasr_algo::pit_fill`:

- New: 8.2 with ST-21 and ST-22, which give their windows, their treatment of
  cells without data, their order and their needs for EN-15; V309 to V312;
  OQ-264 to OQ-268.

P2a-5b, the engine that runs a pipeline (2026-12-24), in `lasr_engine::engine`:

- 6.5: the contract of a stage as built, one set of calls for both modes, in
  place of `process` and the calls for streaming beside it. What a chunk without
  points, a stopped one and a failed one give a stage is in a table.
- EN-31: the parts of the chunks are added up as they come to their turn, and
  what waits for its turn is bounded by its size.
- EN-45: a signal while the stages finish leaves all files of the run or none.
- EN-44: the entry of a failed chunk names the files that it had committed.
- EN-10: the directory of each output is tried before anything is read.
- EN-44: a failed chunk is told as it fails. A panic of a stage in the calls of
  the run ends the run.
- EN-48 and EN-49: the order of the result, the report and the 100 of the
  progress, what the report does not know, and what does not depend on the
  threads.
- IO-5: a run warns of a bound of open files that the system lowered.
- IO-17: the pages of a COPC hierarchy that were left out are in the report, and
  told once for each file.
- The cases of `stop_if` run, `stop_if_streaming` too, on which lasR crashes
  (V18).
- New: OQ-211 to OQ-213.

P3c-3a, the kernel of `classify_with_csf` as a function of columns (2026-12-24),
in `lasr_algo::csf`:

- New: 8.5 with ST-18, which gives the cloth, its order, its memory and what it
  refuses; V325 to V327; OQ-284 to OQ-286.

P2a-4h, the engine tuned, and the means to measure it (2026-12-24):

- IO-49: a job looks at X and Y first where a piece is likely decoded in vain.
  EN-43 says which chunks need a damaged piece.
- IO-50: chunks by file with a buffer share units (OQ-9, OQ-223).
- EN-26: several units at once of a chunk that is beyond the budget.
- QR-4 through the engine: at the default limit 1, 4, 16 and 64 chunks with
  buffers ask for each of the 1,592 tiles once and decode it once.
- New: V269, OQ-219 to OQ-223. The measurement of record is still to be made, with
  `tools/bench/engine.sh`.

P2b-2, the GeoTIFF writer and the VRT (2026-12-24), in `lasr_io::geotiff`:

- IO-55 says how the bands lie in a file, when it is a BigTIFF, what lies beyond
  the last row and column, and which rasters are refused. IO-56 says what is
  changed in keys that are copied and which are not, that no WKT longer than
  GDAL reads is written, and when there is no warning. IO-58 says which CRS a
  VRT carries, how it names its files and when it is refused.
- `miniz_oxide`, which QR-12 lists, is a dependency of `lasr-io` now, with
  `adler2` (0BSD, MIT or Apache-2.0), the one crate it brings, and so is `rayon`.
- After the answers to its questions: what lies beside a raster that is replaced
  goes, and copied keys with a vertical EPSG code are of revision 1.1 (IO-56).
- New: V291 to V294, OQ-244 to OQ-248, answered by D275 to D279.
- After the review: keys with a count or a text that GDAL refuses are not
  copied, a WKT that cannot be parsed is not written (IO-56), and a VRT names no
  vertical code that GDAL does not know (IO-58).

P3a-1, spatial indexes (2026-12-24), `lasr_algo::index`:

- Section 7.5 is new, SX-1 to SX-6: the k-d tree, the partition of the plane and
  the groups, on which numbers they compute, what is inside, the order of ties
  and their memory.
- V305 to V308 are new: the radius that lasR takes for its square, the rounding
  of its distances, the neighbours that it loses with a filter, and its tolerance
  around triangles.
- New: OQ-259 to OQ-261, answered by D288 to D290.
- After the review: a partition of crowded points, which is a tree, leaves out
  what is in the box of a circle or a triangle and not in the shape (SX-6). Groups
  take 32 bytes a point while they are built, not 48, and a test holds the memory
  of building each index. A point is within any radius of itself.

P3-1, the corpus of phase 3 (2026-12-24):

- New: V329, cells whose centre lies just beside a triangle; V330, heights above
  a raster at the edge of a chunk; OQ-289, what `load_matrix` adds to the
  result.
- EN-9 has the results of the stages of phase 3, and appendix B the shapes of
  their keys, as lasR's builders write them.

P3c-1a, the kernels on voxels and cells (2026-12-24):

- Section 7.4 is new: FX-17 to FX-22 say what `sampling_voxel`,
  `sampling_pixel`, `sampling_poisson`, `filter_grid`, `classify_with_ivf` and
  `sort` do to one cloud, what decides between equal points, and which buffer
  each needs.
- EN-29 names `filter_grid` among the stages that use their filter differently.
- EN-41 gives the seed of the sampling stages, which is not that of a chunk
  (D271).
- New: V313, V315 and V316, and OQ-269 to OQ-273, answered by D270 to D274.

P2b-1, rasters before `rasterize` is a stage (2026-12-24):

- DM-29 puts a point on the outer edge of a raster in its last row or column also
  where the rounding of DM-28 leaves it outside (V287).
- DM-32 says that counts are summed as whole numbers.
- IO-57 says what the store of a merged raster keeps, its limit of memory, and
  what ends it. EN-23 counts that memory also when there is a scratch file.
- EN-12 and EN-27 name what a run with `--keep-going` gathers (D269).
- New: V287, OQ-239 to OQ-241, answered with OQ-22 by D266 to D269.

P2a-8b, `lasr run` (2026-12-24):

- Section 9 gives the order of a run, and CL-1 the status when a file cannot be
  made (OQ-229).
- EN-45: a signal while the result or the report waits for its reader ends the
  program (OQ-230), and EN-48: 100 does not wait for a pipe.
  Measured on a server that does not answer: the program ended some 50 ms after
  each of the three signals, and left the report alone.
- The program raises its soft limit of open files (OQ-188).
- The corpus runs through the program: 63 cases on the fixtures and 50 on the data
  directory have stages that are built, and give what lasR gave but for the
  deviations of the manifest.
- New: OQ-229 and OQ-230.

P2a-7b, `write_las` as a stage of the engine (2026-12-24):

- Every case of the corpus that only writes files runs on the engine, loaded and
  streaming, with 1, 2 and 8 threads, and gives lasR's files but for the
  deviations.
- DM-14: a source too far for the scale of the first is refused by the plan of
  every run, not only of one that writes, and a box that its own source cannot
  hold is not believed.
- IO-27: what becomes of a tile of an EPT dataset with GPS times of the other
  encoding.
- ST-9: a file of the run to which no chunk comes is not written, with a warning.
- EN-24: a run that writes a benchmark tile stayed within its budget by what the
  system reports, in eight runs with 1 and 32 threads, of LAS and LAZ, loaded and
  streaming, from 512 MiB to 16 GiB.
- EN-17: `lasr plan` makes the stages, so that it refuses and warns as a run does,
  and its memory is that of the run, with what the stages take. A stage that this
  version does not run yet is a warning there.
- EN-37: `lasr run` on a file system of 4 MiB that ran full, LAS and LAZ, a file
  for the run and one for each chunk, gave 1 and an error that names the file, and
  left only whole files, or with `--keep-partial` those that it named too.
- New: V283, OQ-234 and OQ-235.

P2a-6b, the other point stages, `nothing` and `info` on the engine (2026-12-24):

- ST-2 names the lines for the depths of a COPC file, and says which source,
  schema, CRS and unit the text is of, what stands where something is not known,
  and which piece of a chunk prints it.
- DM-39 says when the header of the first file of a VPC is read for its CRS.
- New: V275 to V278 and OQ-224 to OQ-226.

P2a-4i, chunks wait for the first units (2026-12-24):

- EN-24: a chunk counts with what it may come to keep while no unit has confirmed
  the declared box (D240, OQ-294, OQ-295).
- IO-12: the bound of the bytes kept is that of the run, not of each window.
- EN-22, QR-7: the budget is what the engine plans with. What the allocator of the
  system keeps can take the process beyond it (D326): D223 holds no longer
  that a run stays within its budget without a setting of the allocator.
- New: OQ-294, OQ-295, answered by D304 and D305, and OQ-296, answered
  by D326. OQ-191 is built.

P2a-4j, what a stage takes for the points of a chunk (2026-12-24):

- EN-24: it goes by the points that the chunk decodes, up to a most, and no longer
  counts with the most for every chunk. The most does not trust what a VPC or
  `ept.json` counts, and the buffers of the files count too.

P2b-1b, `rasterize` on the engine (2026-12-24):

- ST-8 says which extensions an output can have and when the raster of a run is
  not written. 6.5 has two more calls of a stage, `told` and `merge`.
- EN-12 and EN-27 are built: the estimate of a chunk counts the cells of its
  rasters, and with `--keep-going` those that a streaming chunk gathers.
- New: V353, OQ-315 to OQ-317.

P2b-3, the `.vrt` output of `rasterize` (2026-12-24):

- IO-58 says that a VRT and its files are one output, what happens to it when
  chunks fail or are stopped, what an older one leaves, and how the files are
  named when the VRT is a link. EN-37 and EN-39 name the exception.
- New: V354, OQ-318 and OQ-319.

The reviews of P2b-1b and P2b-3 (2026-12-24):

- IO-58 follows D328: an older VRT is taken away before a file that it may list
  is replaced, and it says what a killed run and a failed rename leave. The
  second text of IO-59, for one band alone, is gone.
- EN-46 names the raster of a run without a chunk, which is written.
- 6.5: what goes wrong once a chunk merges ends the run.
- EN-25: a plan and a run tell the same chunks as too large. EN-26: what a stage
  may use of the memory of the units.

P3-1, the corpus of phase 3 (2026-12-24):

- New: V329, cells whose centre lies just beside a triangle; V330, heights above
  a raster at the edge of a chunk; OQ-289, what `load_matrix` adds to the
  result.
- EN-9 has the results of the stages of phase 3, and appendix B the shapes of
  their keys, as lasR's builders write them.

P3c-3c, first half, the stage `classify_with_csf` (2026-12-24):

- ST-18 says what the filter, the chunks, a signal and the memory have to do with
  the cloth; the catalogue of section 8 marks the stage as built, and appendix B
  has the shape of `rigidness`.
- After the review of the kernel: 29 bytes for a particle in place of 25, for the
  search for heights was not counted in full, and D322.
- New: V328, OQ-287 and OQ-288.
- After D332 and D333: EN-12 and ST-18 have the warning of a chunk that is cut,
  and ST-18 that of a cloth that did not arrive, what chunks, a larger buffer and
  noise do to the classes, and what becomes of a class above 31 (V39).
- After the second review: a warning of its own for a `time_step` with which the
  cloth ends at its first step, and what a few points far too low do.

P3a-2, products and connections, and points moved by a matrix (2026-12-24):

- EN-1 and EN-32 say what is checked of a connection and what a product counts
  in. The table of 8.3 is that of the code: a test compares them. 8.3 says that
  `transform_with` a matrix can stream, and that a connected `rasterize` cannot.
- EN-12 and ST-14: no chunk is split in a run where a stage after a matrix asks
  for one chunk.
- ST-10 converts needs in metres to degrees, and DM-39 has the CRS that a VPC
  does not declare read for them (D309).
- New: V357; OQ-320, a need in metres over geographic coordinates; OQ-321, a
  product of the old coordinates.
- After the review: a need of cells grows behind a turn (EN-15, D323), ST-11 says
  how a place is sure behind a matrix, and the area of `summarise` follows the
  points (ST-14, D324). New: V359 and V360, and V358, coordinates that a matrix
  moves beyond what can be stored, which a case of the corpus showed.

P3c-2, the kernels of noise (2026-12-24), `lasr_algo::sor` and `lasr_algo::ipf`:

- Section 7.6 is new, FX-23 and FX-24.
- lasR on one thread finds the same points without exception, 34 results on five
  clouds (`tests/golden/noise`), when its radius is the square of ours.
- V349 and V350 are new: lasR cuts `m`, and finds nothing where `k` is not below
  the number of points.
- New: OQ-311 and OQ-312, answered by D291 and D292.

P3c-2, the stages of noise (2026-12-24), `classify_with_sor` and
`classify_with_ipf`:

- ST-17 says what the stages refuse, what their buffers hold and what a chunk
  loses with less, and that a run warns of a radius that lasR takes for a square.
- EN-15: what stages need that change points by their neighbours adds up; of
  that and the need of a raster that the stage reads, the larger is added.
- FX-23 counts the room that each thread takes for the neighbours.
- V301 and V305 are the deviations of the corpus cases `classify_ipf` and
  `hw_classify_ipf_filter`. For the radius that lasR looks for, `classify_ipf` and
  `classify_sor` have its classes without exception.
- New: OQ-313.
- After D333: EN-12 and ST-17 have the warning of a chunk that is cut.

P3a-3, the reader of GeoTIFF files (2026-12-24), in `lasr_io::geotiff`:

- IO-59 says which layouts, compressions and samples are read, what is refused,
  and the limits that a file meets before anything is allocated.
- QR-12: `tiff` is out and `weezl` is in (D295). `ruzstd` and `weezl` are
  dependencies of `lasr-io` now, each without one of its own.
- QR-8: the target `geotiff_read` and what its calls may hold.
- After the review: the no-data values that GDAL takes (V342), a remote window
  whose strips and tiles are asked for together, and a store of the unpacked
  ones, which a caller gives a size.
- After the answers to its questions: a raster without GeoTIFF keys has the CRS
  of the `.aux.xml` beside it (IO-59, D316).
- New: D295, V337, V338 and V342, OQ-297 to OQ-299.

P3c-1b, the stages on voxels and cells (2026-12-24):

- EN-15: the needs of stages that change points by their neighbours add up.
- ST-23 is new, and the table of 8.3 has the buffer needs that FX-20 and FX-21
  give.
- FX-17: how far whole cells reach beyond a chunk, and beyond a disc.
- FX-18: a `shuffle_size` below 0 is the order of the cloud, as 0 is.
- Appendix B has the shape of `force_map`.
- After the review: a loaded chunk has its points in the order of the catalog for
  the stages that go by the points around a point (EN-26, D345), and voxels too
  fine for the box of a source are an error of the plan (EN-10). Behind a turn the
  buffer of voxels and cells is their diagonal, that of a distance stays (EN-15).
- New: V361 to V363 and V374, and OQ-325.

P3a-4, raster files read by window (2026-12-24):

- EN-33 says what the window of a chunk holds and what it counts in, ST-15 which
  cell a point gets and when two CRS differ. The raster of a `load_raster` is a
  product of the chunk now, not of the run (8.3, EN-32), so that the stages that
  take a raster need not know where it comes from.
- New: OQ-322, a NaN in a raster file, answered by D321.
- EN-23 has the strips and tiles that are kept unpacked, and the I/O layer of a
  run with a remote raster.
- After the review: D346, the cells of points beside the window (EN-33, ST-13),
  and D350, the store of what chunks ask for again and its warning (EN-23).

P2b-4a, what a release needs besides the measurements (2026-12-24):

- CL-3: `lasr version --licenses` prints the notices that D13 asks for, from a
  list that a script of the project makes from the sources of the crates and that
  the binary holds. It is of the platform and the features of the binary.
- QR-9 says how the binaries of a release are built and what they need of the
  system, QR-11 that the one for Windows holds the C runtime, and QR-14 that the
  list is checked.
- `docs/pipelines.md` is the reference of the JSON of a pipeline. A test runs its
  examples and those of the README, and holds its sections against the stages
  that run.
- ST-6: `remove_attribute(s)` and `keep_attributes` warn of a name that is of no
  attribute (D341).
- New: OQ-330 to OQ-332, V365.

P3c-3c, the stage `classify_with_ptd` (2026-12-24):

- ST-19 says in what unit the ring is, what a chunk changes and what is checked
  at plan time. AL-10 counts its memory by the candidates and can be stopped.
- After the review of the kernel AL-10 says what points at one height and at
  regular places do to the classes, and counts the ring in the memory.
- New: V346; OQ-307, the 0.75 of outliers in feet; OQ-308, geographic
  coordinates.
- Appendix B has the shapes of `rotation` and `buffer_size`.
- After the review of the stage: the 0.75 of outliers is metres (D342), for
  which DM-36 has the unit of the heights and DM-39 says that it makes no other
  CRS; geographic coordinates are refused (D343); equal points count in the
  order of the catalog (D345, EN-26); a `rotation` gives a warning. V346 names
  them all.
- With `classify_with_csf` (ST-18): that stage refuses geographic coordinates too,
  and both warn of a chunk that is cut (EN-12). A chunk counts with the larger of
  the cloths and the triangulations of its stages (EN-13).

P3a-5, a raster as a product of its chunk (2026-12-24):

- After the review: a cell of a circle, or beside a file that was not read, is
  complete by a test of its own; one that a buffer ends beside is complete only
  when `snap` can put no point into it from beyond; a point on the last line of
  a query is in the cell beyond it in the window (DM-30); and the estimate of a
  raster for later stages has the cells of the buffer (EN-24).
- DM-30 says what the window of a chunk holds for later stages, and which of its
  cells are complete; ST-14 where a raster lies behind a matrix. New: OQ-342.
