# Build stage
FROM rust:alpine AS builder

# Install build dependencies for Alpine
RUN apk add --no-cache musl-dev openssl-dev openssl-libs-static pkgconfig

WORKDIR /app

# Add musl target for static linking
RUN rustup target add x86_64-unknown-linux-musl

# Set environment variables for OpenSSL static linking
ENV OPENSSL_STATIC=1
ENV OPENSSL_DIR=/usr

# Copy manifests
COPY Cargo.toml Cargo.lock ./

# Copy source code
COPY src/ src/
COPY migrations/ migrations/
COPY build.rs build.rs

# Build application for musl target
RUN cargo build --release --target x86_64-unknown-linux-musl

# Runtime stage
FROM alpine:latest

# Pinned Litestream release used for continuous SQLite replication to
# DigitalOcean Spaces. The Linux amd64 tarball is statically linked.
ARG LITESTREAM_VERSION=0.5.21
ARG LITESTREAM_SHA256=c6bf22d41d4d33a1b7bdcab72babba74f412d20b3404ac4079dd32902c914cb6

# Install runtime dependencies
RUN apk add --no-cache ca-certificates wget \
    && wget -O /tmp/litestream.tar.gz "https://github.com/benbjohnson/litestream/releases/download/v${LITESTREAM_VERSION}/litestream-${LITESTREAM_VERSION}-linux-x86_64.tar.gz" \
    && echo "${LITESTREAM_SHA256}  /tmp/litestream.tar.gz" | sha256sum -c \
    && tar -C /usr/local/bin -xzf /tmp/litestream.tar.gz litestream \
    && chmod 755 /usr/local/bin/litestream \
    && rm /tmp/litestream.tar.gz \
    && litestream version

WORKDIR /app

# Copy binary from build stage
COPY --from=builder /app/target/x86_64-unknown-linux-musl/release/stellar-cartography /app/stellar-cartography
COPY litestream.yml /app/litestream.yml
COPY scripts/docker-entrypoint.sh /app/docker-entrypoint.sh

# Keep the bootstrap seed off the live DATABASE_URL path. If the live file
# already existed at boot, `litestream restore -if-replica-exists` would skip
# restoring from Spaces and replication would overwrite the bucket with stale
# seed data after a container restart.
RUN mkdir -p /app/data /app/data/cache /app/seed
COPY data/stellar.db /app/seed/stellar.db

# Create non-root user
RUN addgroup -g 1000 appuser && \
    adduser -D -s /bin/sh -u 1000 -G appuser appuser && \
    chmod 755 /app/docker-entrypoint.sh && \
    chown -R appuser:appuser /app

USER appuser

# Expose port
EXPOSE 3000

# Set environment variables
ENV RUST_LOG=info
ENV DATABASE_URL=/app/data/stellar.db
ENV SEED_DB_PATH=/app/seed/stellar.db
ENV LITESTREAM_CONFIG=/app/litestream.yml

# Restore-on-boot, then run the server (under Litestream when configured)
ENTRYPOINT ["/app/docker-entrypoint.sh"]
