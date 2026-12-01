# ClusterFuzzLite build image for the DocSlurp harnesses (fuzz/README.md). Ubuntu 24.04: the tree
# is C++23. Libraries come from the distribution; build.sh ships the shared ones beside the
# fuzzers, so the runner image needs none of them.
FROM gcr.io/oss-fuzz-base/base-builder-rust:ubuntu-24-04
RUN apt-get update && apt-get install -y --no-install-recommends \
      cmake ninja-build pkg-config patchelf zip python3 \
      libfreetype-dev libfontconfig-dev libjpeg-dev libopenjp2-7-dev libpng-dev libcairo2-dev \
      liblcms2-dev zlib1g-dev fonts-dejavu-core \
 && rm -rf /var/lib/apt/lists/*
COPY . $SRC/doppler
WORKDIR $SRC/doppler
COPY .clusterfuzzlite/build.sh $SRC/
