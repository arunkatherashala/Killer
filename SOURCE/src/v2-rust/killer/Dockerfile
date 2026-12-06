# syntax=docker/dockerfile:1
#
# Container image of the `killer` CLI. Build context: this crate directory.
#
#   docker build -t killer:dev .
#   docker run --rm -p 8080:8080 killer:dev                      # runs docker/main.killer
#   docker run --rm -p 8080:8080 -v "$PWD/app.killer:/app/main.killer:ro" killer:dev
#
# Built and run (--version, a script, TLS, /healthz, HEALTHCHECK) by the `docker-image` job of
# .github/workflows/killer-integration.yml (continue-on-error until it has passed a few times); the default
# suite only has tests/dockerfile.rs, which checks that every COPY source exists. See docs/DEPLOYMENT.md.
#
# Builder and runtime use the same Debian release so the binary's glibc matches.
ARG DEBIAN=trixie

FROM rust:1-slim-${DEBIAN} AS build
WORKDIR /build
# Manifest, lock file and build script first; `--locked` refuses to build if Cargo.lock is out of date.
COPY Cargo.toml Cargo.lock build.rs ./
# Cargo.toml declares the benches by name, so the manifest needs them even for `--bin killer`.
COPY benches ./benches
COPY src ./src
ENV CARGO_PROFILE_RELEASE_STRIP=symbols
RUN cargo build --release --locked --bin killer \
 && install -m 0755 target/release/killer /killer

FROM debian:${DEBIAN}-slim AS runtime
# Only the binary by default (TLS sockets and the TLS server are in-process: rustls, default feature `tls-rustls`).
# `curl` (HTTP client, LLM calls) and CA certificates are optional run-time helpers: pass
#   --build-arg RUNTIME_PACKAGES="ca-certificates curl"
# (plus `openssl` only for a binary built with --no-default-features)
# when your scripts need them (see docs/OPERATIONS.md, "Deployment shape").
ARG RUNTIME_PACKAGES=""
RUN if [ -n "$RUNTIME_PACKAGES" ]; then \
      apt-get update && apt-get install -y --no-install-recommends $RUNTIME_PACKAGES && rm -rf /var/lib/apt/lists/*; \
    fi \
 && useradd --system --uid 10001 --user-group --no-create-home --shell /usr/sbin/nologin killer
COPY --from=build /killer /usr/local/bin/killer
COPY docker/main.killer docker/healthcheck.killer /app/
WORKDIR /app
USER 10001:10001
ENV PORT=8080 \
    KILLER_LOG_FORMAT=json
EXPOSE 8080
# Liveness from inside the container without curl: killer itself sends GET /healthz over a raw socket
# (the program must serve with health: true). Orchestrators should use their own probes instead
# (docs/DEPLOYMENT.md); Kubernetes ignores HEALTHCHECK.
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/killer", "run", "/app/healthcheck.killer"]
ENTRYPOINT ["/usr/local/bin/killer", "run"]
CMD ["/app/main.killer"]
