# lasR's own tests of R and Python (P6c-1, D401): the reference image, unchanged,
# and what the tests need beside lasR. Build it with tools/bindings/run.sh build.
#
# The packages come from the snapshot of Ubuntu's archive that the reference image
# names in /etc/apt/apt.conf.d/50snapshot, so that terra and sf use its GDAL.
ARG REFERENCE=lasr-rs-reference:c16f7aa9
FROM ${REFERENCE}

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      python3-pytest=7.4.4-1 r-cran-httpuv=1.6.14+dfsg-1build2 r-cran-sf=1.0-15+dfsg-1build2 \
      r-cran-terra=1.7-65-1build2 r-cran-testthat=3.2.1-1 \
 && rm -rf /var/lib/apt/lists/* \
 && Rscript -e 'for (p in c("lasR", "testthat", "terra", "sf", "httpuv")) library(p, character.only = TRUE)'
