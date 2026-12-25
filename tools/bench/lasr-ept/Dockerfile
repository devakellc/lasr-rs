# lasR's branch parallel-ept-acquisition (pull request 313 of r-lidar/lasR), whose
# time QR-5 is held against: lasR 0.22.0, which fetches the tiles of an EPT dataset
# side by side. The reference commit does not have it.
#
#   JOBS=3 tools/bench/lasr-ept/build.sh
#
# It is built on the image of tools/reference, with its compiler and its libraries,
# and leaves that image as it is. Its R library is one of its own, /opt/lasr/rlib-pea,
# and R_LIBS names no other, so that lasR v0.23 is not loaded by mistake.
#
# lasR is under the GPL-3, as in the reference image: this recipe fetches it from its
# public repository, by the hash, and holds nothing of it. The image is for
# measurements on the machine that built it and is not published.
ARG BASE=lasr-rs-reference:c16f7aa9
FROM ${BASE}

ARG LASR_COMMIT=67b1cb142326bdff80ea365314f34950f4441e48
ARG JOBS=3

RUN git init -q /opt/lasr/src-pea \
 && cd /opt/lasr/src-pea \
 && git fetch -q --depth 1 https://github.com/r-lidar/lasR.git "${LASR_COMMIT}" \
 && git checkout -q FETCH_HEAD \
 && test "$(git rev-parse HEAD)" = "${LASR_COMMIT}"

RUN mkdir -p /opt/lasr/rlib-pea \
 && cp -a /opt/lasr/src-pea /usr/src/lasR \
 && rm -rf /usr/src/lasR/.git \
 && MAKEFLAGS="-j${JOBS}" R CMD INSTALL --no-docs --no-multiarch \
      --no-test-load -l /opt/lasr/rlib-pea /usr/src/lasR > /opt/lasr/R-install-pea.log 2>&1 \
 || (tail -n 60 /opt/lasr/R-install-pea.log; exit 1) \
 && rm -rf /usr/src/lasR

ENV R_LIBS=/opt/lasr/rlib-pea \
    LASR_COMMIT=${LASR_COMMIT}
