# Deploying a Killer server in a container

Status: **partial**. A `Dockerfile` and `.dockerignore` are maintained in the crate directory and checked by
`tests/dockerfile.rs` (every `COPY` source exists and is in the build context, the build is `--locked`, the runtime
user is not root, the HEALTHCHECK script works against a live server). **The image has not been built or run in this
repository**: there is no Docker in its CI. No image is published. Build it yourself and run your own smoke test first.

Related: [OPERATIONS.md](OPERATIONS.md) (environment variables, limits, what is missing),
[LANGUAGE.md](LANGUAGE.md#http-server-worker-pool) (worker pool),
[metrics](LANGUAGE.md#http-server-prometheus-metrics), [health probes](LANGUAGE.md#http-server-health-probes).

## The image

```sh
cd SOURCE/src/v2-rust/killer
docker build -t killer:dev .
docker run --rm -p 8080:8080 killer:dev                                   # docker/main.killer
docker run --rm -p 8080:8080 -v "$PWD/app.killer:/app/main.killer:ro" killer:dev
```

* Stage 1 `rust:1-slim-trixie`: `cargo build --release --locked --bin killer` (fat LTO, `panic = "abort"`, symbols
  stripped). The build copies only `Cargo.toml`, `Cargo.lock`, `build.rs`, `benches/` and `src/`; the release build
  takes several minutes.
* Stage 2 `debian:trixie-slim` (same Debian release as the builder, so glibc matches; change both with
  `--build-arg DEBIAN=...`): only `/usr/local/bin/killer`, `/app/main.killer` and `/app/healthcheck.killer`, user
  `10001:10001` (no login shell, no home), `EXPOSE 8080`, `ENTRYPOINT ["killer", "run"]`, `CMD ["/app/main.killer"]`.
* No `curl` or `openssl` by default. The HTTP client (`http_*`, LLM calls) needs `curl`; TLS sockets and serving are
  in-process (rustls, default feature `tls-rustls`): `docker build --build-arg RUNTIME_PACKAGES="ca-certificates curl" -t killer:dev .`
  (add `openssl` only for a binary built with `--no-default-features`).
* `HEALTHCHECK` runs `killer run /app/healthcheck.killer`, which sends `GET /healthz` to `127.0.0.1:$PORT` over a raw
  socket (no curl needed) and exits 0 on `200`. Your program must serve with `health: true` on `$PORT`. Kubernetes
  ignores `HEALTHCHECK`; use the probes below.
* A distroless runtime (`gcr.io/distroless/cc-debian12`) also works for the binary alone (it needs only glibc and
  libgcc), but then the builder must be on the same Debian release (bookworm) and there is no way to add `curl`.

Your program should listen on `0.0.0.0` and turn on the probes and metrics:

```killer skip
port = env("PORT")
serve(int(port), handler, {"host": "0.0.0.0", "health": true, "metrics": true, "workers": 2})
```

## Kubernetes

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: killer-app
spec:
  replicas: 2
  selector:
    matchLabels: {app: killer-app}
  template:
    metadata:
      labels: {app: killer-app}
      annotations:
        prometheus.io/scrape: "true"      # if your Prometheus uses annotation discovery
        prometheus.io/port: "8080"
        prometheus.io/path: /metrics
    spec:
      securityContext:
        runAsNonRoot: true
        runAsUser: 10001
        runAsGroup: 10001
      terminationGracePeriodSeconds: 30
      containers:
        - name: app
          image: registry.example.com/killer-app:1.0.0
          ports:
            - {name: http, containerPort: 8080}
          env:
            - {name: PORT, value: "8080"}
            - {name: KILLER_LOG_FORMAT, value: json}
            - {name: KILLER_LOG, value: info}
            - {name: KILLER_PROFILE, value: prod}         # deny polyglot blocks unless allowed
          resources:
            requests: {cpu: 500m, memory: 128Mi}
            limits: {cpu: "2", memory: 512Mi}
          livenessProbe:                  # restart only when the accept loop is gone
            httpGet: {path: /healthz, port: http}
            periodSeconds: 10
            timeoutSeconds: 2
            failureThreshold: 3
          readinessProbe:                 # stop sending traffic while the queue is backed up
            httpGet: {path: /readyz, port: http}
            periodSeconds: 5
            timeoutSeconds: 2
            failureThreshold: 2
          startupProbe:
            httpGet: {path: /healthz, port: http}
            periodSeconds: 1
            failureThreshold: 30
          lifecycle:
            preStop:                      # see "Shutdown" below
              exec: {command: ["/bin/sleep", "5"]}
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities: {drop: [ALL]}
```

Notes:

* `/healthz` stays `200` while the server is overloaded (the queue-full path still answers it), so liveness does not
  restart a busy pod. `/readyz` turns `503` when `ready_queue` requests (default half of `queue`) wait for a worker,
  when the queue is full, or while `server_stop()` drains. With a `health_check` hook `/readyz` waits for a worker;
  keep `timeoutSeconds` above your slowest normal request or readiness flaps under load.
* Probes and scrapes are answered by reader threads and do not count as requests or towards `max_requests`.
* **Workers and CPU.** `workers` defaults to min(CPUs, 8); set it to match the CPU limit (`workers: 2` for
  `cpu: "2"`). Each worker is an OS thread with its own copy of the script's globals, so memory grows with
  `workers` x (size of the globals); measure with your data and set the memory limit with headroom.
* **Shutdown.** While `serve` runs, SIGTERM (and SIGINT) does what `server_stop()` does: the server stops
  accepting, queued connections get `503`, `/readyz` answers `503`, and `serve` waits up to `drain_timeout`
  (default 30 s) for requests in flight, then returns; the script goes on and the process exits `0` when it ends.
  A second SIGTERM exits at once (status 143). Keep `preStop` sleep + `drain_timeout` below
  `terminationGracePeriodSeconds`, or Kubernetes sends SIGKILL in the middle of the drain. The `preStop` sleep keeps
  the pod serving while Kubernetes removes it from the endpoints. `handle_signals: false` turns the handler off
  (SIGTERM then ends the process at once). Run Killer as PID 1 directly (exec form `CMD`/`ENTRYPOINT`, as the
  `Dockerfile` does) or behind an init that forwards signals; a shell wrapper that does not `exec` swallows them.
* **Metrics.** `/metrics` has no authentication. Do not route it through a public ingress. When the queue is full
  the scrape gets `503` (counted in `killer_http_rejected_total`); alert on that and on `up == 0`.
* `readOnlyRootFilesystem: true` is meant for a server that writes nothing (not verified here, the image was never
  run); mount an `emptyDir` for scripts that write files (and point `TMPDIR` at it), or drop the setting.

## Environment variables that matter in a container

All variables: [OPERATIONS.md](OPERATIONS.md#environment-variables).

| Variable | Why |
|---|---|
| `PORT` | read by `docker/main.killer` and `docker/healthcheck.killer` (default 8080); not read by Killer itself |
| `KILLER_LOG`, `KILLER_LOG_FORMAT` | log level and `json` lines on stderr (the image sets `json`) |
| `KILLER_PROFILE=prod`, `KILLER_POLYGLOT_ALLOW` | deny `@lang { }` blocks in production (the image has no other runtimes anyway) |
| `KILLER_ALLOW_PRIVATE_NET` | needed only if the script's HTTP client must reach cluster-internal addresses (disables the SSRF guard process-wide; prefer `allow_private: true` per call) |
| `KILLER_CURL`, `KILLER_OPENSSL` | absolute paths of the helpers when installed with `RUNTIME_PACKAGES` somewhere unusual |
| `KILLER_EVAL_MAX_MEMORY`, `KILLER_CHAN_RECV_TIMEOUT_SECS` | caps of `eval` memory and channel receives |

## Not done

* The image was never built here; there is no published image, no image signing, no SBOM, no multi-arch build
  (the JIT is x86-64 only; on arm64 the interpreter is used).
* No Helm chart or Kustomize base; the YAML above is an example.
