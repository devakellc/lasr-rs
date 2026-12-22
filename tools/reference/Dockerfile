# The interoperability image of plan 2.4 and VF-1: lasR at the reference
# commit (its R package in a private library and its Python module, which is
# the driver that returns the result JSON), PDAL, GDAL, and LAStools' laszip,
# lasinfo and las2las.
# Build it with tools/reference/build.sh; see tools/reference/README.md.
#
# Everything is pinned: the platform (linux/amd64, so that lasR's floating
# point results do not depend on the build machine), the base image by digest,
# Ubuntu packages by an archive snapshot, lasR and LAStools by commit (git
# verifies the hash), PDAL by the SHA-256 of its release tarball.

# The snapshot archive is served over HTTPS (plain HTTP is redirected) and the
# base image has no CA certificates. This stage installs them from the release
# pocket of Ubuntu 24.04, whose version never changes, so that the image proper
# can verify the snapshot server and take every package, ca-certificates
# included, from the snapshot. Only the certificate bundle is copied.
FROM --platform=linux/amd64 ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391 AS certificates
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates=20240203 \
 && rm -rf /var/lib/apt/lists/*

FROM --platform=linux/amd64 ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391

ARG UBUNTU_SNAPSHOT=20261201T000000Z
ARG LASR_COMMIT=c16f7aa913fdcdad23e0966850693570d5aaff7d
ARG LASTOOLS_COMMIT=c46290ec393c637d96508de5032681d40bb77672
ARG PDAL_VERSION=2.9.0
ARG PDAL_SHA256=f0be2f6575021d0c4751d5babd4c1096d4e5934f86f8461914e9f9c6dc63567d
# Parallel compile jobs. The machine it was first built on is shared.
ARG JOBS=8

ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8 \
    TZ=UTC

# Ubuntu 24.04 gives R 4.3.3, GCC 13.3 and GDAL 3.8.4, the versions of the
# lasR build measured in docs/benchmarks.md. It has no PDAL package. The
# snapshot must not be older than the base image (2026-11-23).
COPY --from=certificates /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
RUN echo "APT::Snapshot \"${UBUNTU_SNAPSHOT}\";" > /etc/apt/apt.conf.d/50snapshot \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential bzip2 ca-certificates cmake curl git pkg-config \
      gdal-bin libgdal-dev libproj-dev libgeos-dev libsqlite3-dev \
      libcurl4-openssl-dev libxml2-dev libzstd-dev liblzma-dev zlib1g-dev \
      r-base-core r-base-dev r-cran-rcpp \
      python3 python3-dev python3-numpy python3-gdal pybind11-dev \
 && rm -rf /var/lib/apt/lists/*

# LAStools' laszip and lasinfo, the reference LAZ decoder (LGPL-2.1). The
# converter decompresses lasR's LAZ outputs with it to digest raw records.
# las2las writes the LAS 1.5 fixtures and the LAZ fixtures in small chunks of
# tools/fixtures/generate.py (run.sh fixtures).
RUN git init -q /usr/src/LAStools \
 && cd /usr/src/LAStools \
 && git fetch -q --depth 1 https://github.com/LAStools/LAStools.git "${LASTOOLS_COMMIT}" \
 && git checkout -q FETCH_HEAD \
 && test "$(git rev-parse HEAD)" = "${LASTOOLS_COMMIT}" \
 && cmake -S . -B build -DCMAKE_BUILD_TYPE=Release > /dev/null \
 && cmake --build build --target laszip lasinfo las2las -j "${JOBS}" > /dev/null \
 && install -m 755 bin64/laszip64 /usr/local/bin/laszip \
 && install -m 755 bin64/lasinfo64 /usr/local/bin/lasinfo \
 && install -m 755 bin64/las2las64 /usr/local/bin/las2las \
 && rm -rf /usr/src/LAStools

# PDAL, built from its release tarball against the system GDAL and PROJ.
RUN mkdir -p /usr/src/pdal && cd /usr/src/pdal \
 && curl -sSfL -o pdal.tar.bz2 \
      "https://github.com/PDAL/PDAL/releases/download/${PDAL_VERSION}/PDAL-${PDAL_VERSION}-src.tar.bz2" \
 && echo "${PDAL_SHA256}  pdal.tar.bz2" | sha256sum --check --quiet \
 && tar -xjf pdal.tar.bz2 --strip-components=1 \
 && cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DWITH_TESTS=OFF \
      -DCMAKE_INSTALL_PREFIX=/usr/local > /dev/null \
 && cmake --build build -j "${JOBS}" > /dev/null \
 && cmake --install build > /dev/null \
 && ldconfig \
 && rm -rf /usr/src/pdal

# lasR from the public repository at the reference commit. The source stays
# in the image, for reading.
RUN git init -q /opt/lasr/src \
 && cd /opt/lasr/src \
 && git fetch -q --depth 1 https://github.com/r-lidar/lasR.git "${LASR_COMMIT}" \
 && git checkout -q FETCH_HEAD \
 && test "$(git rev-parse HEAD)" = "${LASR_COMMIT}"

# The R package, in a private library. R CMD INSTALL works on a copy so that
# the source stays clean.
RUN mkdir -p /opt/lasr/rlib \
 && cp -a /opt/lasr/src /usr/src/lasR \
 && rm -rf /usr/src/lasR/.git \
 && MAKEFLAGS="-j${JOBS}" R CMD INSTALL --no-docs --no-multiarch \
      --no-test-load -l /opt/lasr/rlib /usr/src/lasR > /opt/lasr/R-install.log 2>&1 \
 || (tail -n 60 /opt/lasr/R-install.log; exit 1) \
 && rm -rf /usr/src/lasR

# The Python module pylasr, built with lasR's own CMake file. Its execute()
# returns Engine::to_json, which R does not give (VF-2).
RUN cmake -S /opt/lasr/src/python -B /usr/src/pylasr-build \
      -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_VISIBILITY_PRESET=hidden \
      -DCMAKE_VISIBILITY_INLINES_HIDDEN=ON > /dev/null \
 && cmake --build /usr/src/pylasr-build -j "${JOBS}" > /dev/null \
 && mkdir -p /opt/lasr/python \
 && mv /opt/lasr/src/python/pylasr*.so /opt/lasr/python/ \
 && rm -rf /usr/src/pylasr-build

ENV R_LIBS=/opt/lasr/rlib \
    PYTHONPATH=/opt/lasr/python \
    LASR_COMMIT=${LASR_COMMIT}

# The files of tools/reference the image is built from. versions.py records
# their SHA-256 in /opt/lasr/versions.json; run_corpus.py refuses to run when
# they differ from the repository, that is when the image is stale.
COPY Dockerfile lasr_run.py versions.py /opt/lasr/reference/
RUN install -m 755 /opt/lasr/reference/lasr_run.py /usr/local/bin/lasr-run \
 && python3 /opt/lasr/reference/versions.py \
      --ubuntu-snapshot "${UBUNTU_SNAPSHOT}" --lastools "${LASTOOLS_COMMIT}" \
      --sources /opt/lasr/reference > /opt/lasr/versions.json \
 && cat /opt/lasr/versions.json

WORKDIR /work
