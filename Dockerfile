# Floor for the system trust store, as in Guardian: 20250419~deb12u2 distrusts
# the compromised eMudhra intermediates.
ARG MIN_CA_CERTIFICATES_VERSION=20250419~deb12u2

FROM rust:1.98.1-bookworm@sha256:93ce27a88655056a51dbdd8f5f2d7ddc071c7b0070fb288a37b5a285fc83971e AS builder
ARG MIN_CA_CERTIFICATES_VERSION
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libpq-dev \
    && dpkg --compare-versions "$(dpkg-query -W -f='${Version}' ca-certificates)" ge "$MIN_CA_CERTIFICATES_VERSION" \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
ENV SOURCE_DATE_EPOCH=0
ENV RUSTFLAGS="--remap-path-prefix /app=. --remap-path-prefix /usr/local/cargo=cargo"
ARG GUARDIAN_GIT_COMMIT=unknown
ENV GUARDIAN_GIT_COMMIT=${GUARDIAN_GIT_COMMIT}
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
# The shared crates resolve as ../guardian-commons from /app. Pass them as a
# named build context: docker build --build-context commons=../guardian-commons .
COPY --from=commons Cargo.toml /guardian-commons/Cargo.toml
COPY --from=commons crates /guardian-commons/crates
COPY crates ./crates
# Network families compiled in (Cargo features of coordinator-server). The
# released image has all of them; scripts/image-families.sh normalizes a
# selection for a variant.
ARG FAMILIES=stellar,evm
RUN case "$FAMILIES" in ""|*[!a-z,]*) echo "FAMILIES must be comma-separated family names" >&2; exit 1;; esac \
    && cargo build --release --locked -p coordinator-server --bin guardian-coordinator \
       --no-default-features --features "$FAMILIES"

FROM debian:bookworm-slim@sha256:734a72b3d6142a71993b4bc580ca01d8ca687f77a2c422d96a961d3376b179bc
ARG MIN_CA_CERTIFICATES_VERSION
ARG GUARDIAN_GIT_COMMIT=unknown
ARG FAMILIES=stellar,evm
# The deploy (guardian-workflows) reads this to refuse a stack that serves a family the
# image lacks.
LABEL org.opencontainers.image.revision=${GUARDIAN_GIT_COMMIT} \
      io.openzeppelin.guardian-coordinator.families=${FAMILIES}
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libpq5 \
    && dpkg --compare-versions "$(dpkg-query -W -f='${Version}' ca-certificates)" ge "$MIN_CA_CERTIFICATES_VERSION" \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin coordinator
COPY --from=builder /app/target/release/guardian-coordinator /usr/local/bin/guardian-coordinator
USER 10001:10001
ENV GUARDIAN_HTTP_ADDR=0.0.0.0:3100 \
    GUARDIAN_METRICS_ADDR=0.0.0.0:9464
EXPOSE 3100 9464
ENTRYPOINT ["/usr/local/bin/guardian-coordinator"]
