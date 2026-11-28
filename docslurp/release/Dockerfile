# Runtime image for Doppler: ghcr.io/docslurp/doppler (built by .github/workflows/release.yml).
#
# It contains the release tarball for the image's architecture, unpacked in /opt/doppler with
# bin/ on PATH, and nothing is compiled here. The build context is a directory holding
# doppler-<version>-linux-x86_64.tar.gz and doppler-<version>-linux-aarch64.tar.gz:
#
#   docker buildx build --platform linux/amd64,linux/arm64 --build-arg VERSION=0.1.0 \
#     -f docslurp/release/Dockerfile dist/
#
# No ENTRYPOINT: name the tool to run.
#
#   docker run --rm -v "$PWD":/work ghcr.io/docslurp/doppler pdftomarkdown report.pdf > report.md
ARG BASE=debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0

FROM ${BASE} AS unpack
ARG VERSION
ARG TARGETARCH
COPY doppler-${VERSION}-linux-*.tar.gz /tmp/
RUN set -eu; \
    case "${TARGETARCH}" in \
      amd64) arch=x86_64 ;; \
      arm64) arch=aarch64 ;; \
      *) echo "unsupported architecture ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    tar -xzf "/tmp/doppler-${VERSION}-linux-${arch}.tar.gz" -C /opt; \
    mv "/opt/doppler-${VERSION}-linux-${arch}" /opt/doppler; \
    chown -R 0:0 /opt/doppler

FROM ${BASE}
# The binaries need only glibc. Added for documents that do not embed what they use: a
# fontconfig configuration with the Liberation fonts (metric-compatible with Helvetica, Times
# and Courier) for rendering, and poppler-data (CMaps) for Chinese, Japanese and Korean text.
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends fontconfig fonts-liberation2 poppler-data \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --uid 10001 --user-group --create-home --home-dir /home/doppler doppler \
 && mkdir /work && chown doppler:doppler /work
COPY --from=unpack /opt/doppler /opt/doppler
ENV PATH=/opt/doppler/bin:${PATH}
USER 10001:10001
WORKDIR /work
