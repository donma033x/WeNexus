FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p gateway
RUN mkdir -p /rootfs/data && chown 10001:10001 /rootfs/data

# Static musl build (runs anywhere, no libc needed)
FROM rust:1-bookworm AS build-musl
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN case "$TARGETARCH" in amd64) target=x86_64-unknown-linux-musl;; arm64) target=aarch64-unknown-linux-musl;; *) exit 1;; esac \
    && rustup target add "$target" \
    && CC=musl-gcc RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --release -p gateway --target "$target" \
    && install -m 755 "target/$target/release/wenexus" /wenexus \
    && mkdir -p /rootfs/data && chown 10001:10001 /rootfs/data

# Bare static binary: docker buildx build --target binary --output type=local,dest=out .
FROM scratch AS binary
COPY --from=build-musl /wenexus /wenexus

# Small image: static binary on scratch, CA bundle copied in
FROM scratch AS small
COPY --from=build-musl /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build-musl /wenexus /wenexus
COPY --from=build-musl --chown=10001:10001 /rootfs/data /data
USER 10001:10001
ENV LISTEN=0.0.0.0:8080 DATABASE_URL=sqlite:///data/gateway.db?mode=rwc MEDIA_DIR=/data/media SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt
VOLUME /data
EXPOSE 8080
CMD ["/wenexus"]

# debian-slim with a shell for debugging (compose builds the `small` target above)
FROM debian:bookworm-slim AS slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 -d /data gw && mkdir /data && chown gw /data
COPY --from=build /src/target/release/wenexus /usr/local/bin/wenexus
USER gw
ENV LISTEN=0.0.0.0:8080 DATABASE_URL=sqlite:///data/gateway.db?mode=rwc MEDIA_DIR=/data/media
VOLUME /data
EXPOSE 8080
CMD ["wenexus"]
