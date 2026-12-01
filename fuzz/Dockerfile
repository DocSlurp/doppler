# Local fuzzing image for the DocSlurp harnesses (see fuzz/README.md): clang with libFuzzer,
# ASan and UBSan, the libraries the utils link, fonts for font recovery, and Python for the
# seed generators, and Rust nightly with cargo-fuzz. Not used by CI (ClusterFuzzLite has its own image in .clusterfuzzlite/).
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      clang-19 lld-19 llvm-19 libclang-rt-19-dev cmake ninja-build ccache pkg-config \
      libfreetype-dev libfontconfig-dev libjpeg-dev libopenjp2-7-dev libpng-dev libcairo2-dev \
      liblcms2-dev zlib1g-dev python3 git ca-certificates curl procps \
      fonts-dejavu-core fonts-liberation2 \
 && rm -rf /var/lib/apt/lists/* \
 && ln -s /usr/bin/clang-19 /usr/local/bin/clang && ln -s /usr/bin/clang++-19 /usr/local/bin/clang++ \
 && ln -s /usr/bin/llvm-symbolizer-19 /usr/local/bin/llvm-symbolizer \
 && ln -s /usr/bin/clang-19 /usr/local/bin/cc && ln -s /usr/bin/clang++-19 /usr/local/bin/c++
# Rust nightly and cargo-fuzz for the doppler-md targets (docslurp/doppler-md/fuzz)
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain nightly \
 && cargo install cargo-fuzz --locked
ENV CC=clang CXX=clang++ CCACHE_DIR=/ccache
