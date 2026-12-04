# syntax=docker/dockerfile:1
# One image with everything the bot runs. Builds natively on amd64 and arm64 (OCI Ampere).

# ---------- the bot ----------
FROM rust:1.99-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
COPY prompts ./prompts
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && cp target/release/taskobot /taskobot

# ---------- speech to text (whisper.cpp) ----------
FROM debian:trixie-slim AS whisper
ARG WHISPER_VERSION=v1.9.6
# ON tunes for the CPU doing the build: much faster, but the image then only runs on that kind of CPU.
ARG WHISPER_NATIVE=OFF
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates cmake g++ git make
RUN git clone --depth 1 --branch "$WHISPER_VERSION" https://github.com/ggml-org/whisper.cpp /whisper \
    && cmake -S /whisper -B /whisper/build -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
       -DGGML_NATIVE="$WHISPER_NATIVE" -DWHISPER_BUILD_TESTS=OFF \
    && cmake --build /whisper/build --parallel "$(nproc)" --target whisper-cli

# ---------- Claude Code ----------
FROM debian:trixie-slim AS claude
ARG CLAUDE_VERSION=2.1.336
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl
RUN curl -fsSL https://claude.ai/install.sh | bash -s "$CLAUDE_VERSION" \
    && cp -L /root/.local/bin/claude /claude && /claude --version

# ---------- final ----------
FROM debian:trixie-slim
# ffmpeg: voice notes. poppler-utils: lets Claude read PDFs. curl: health check.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl ffmpeg libgomp1 poppler-utils tini tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home bot \
    && mkdir /data && chown bot /data
COPY --from=claude /claude /usr/local/bin/claude
COPY --from=whisper /whisper/build/bin/whisper-cli /usr/local/bin/whisper-cli
COPY --from=build /taskobot /usr/local/bin/taskobot
USER bot
ENV DATA_DIR=/data
VOLUME /data
EXPOSE 8080
# The bot shuts down cleanly on SIGINT.
STOPSIGNAL SIGINT
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD curl -fsS http://127.0.0.1:8080/health || exit 1
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["taskobot"]
