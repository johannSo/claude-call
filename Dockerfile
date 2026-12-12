# syntax=docker/dockerfile:1

# ---- Frontend: Next.js static export --------------------------------------
FROM node:26-bookworm-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

# ---- Server: Go with cgo (sherpa-onnx, libopus) ----------------------------
FROM golang:1.27-bookworm AS server
RUN apt-get update \
 && apt-get install -y --no-install-recommends libopus-dev pkg-config \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY go.mod go.sum ./
RUN go mod download
COPY . .
COPY --from=web /src/web/out ./web/out
ARG VERSION=dev
RUN CGO_ENABLED=1 go build -trimpath -ldflags "-s -w -X main.version=${VERSION}" -o /out/claude-call ./cmd/claude-call
# sherpa-onnx ships prebuilt shared libraries inside its Go module.
RUN mkdir -p /out/lib \
 && cp "$(go list -m -f '{{.Dir}}' github.com/k2-fsa/sherpa-onnx-go-linux)/lib/$(uname -m)-unknown-linux-gnu/"*.so /out/lib/

# ---- Runtime ---------------------------------------------------------------
FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends libopus0 ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home /data claude-call \
 && mkdir -p /data && chown claude-call /data
COPY --from=server /out/lib/ /usr/local/lib/claude-call/
COPY --from=server /out/claude-call /usr/local/bin/claude-call
ENV LD_LIBRARY_PATH=/usr/local/lib/claude-call \
    CLAUDE_CALL_ADDR=:8080 \
    CLAUDE_CALL_DATA_DIR=/data
USER claude-call
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=60s \
  CMD curl -fsS http://127.0.0.1:8080/api/v1/health || exit 1
ENTRYPOINT ["/usr/local/bin/claude-call"]
