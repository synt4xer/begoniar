# syntax=docker/dockerfile:1
# Pinned linux/arm64 OrbStack build environment for begoniar.

FROM --platform=linux/arm64 rust:1.85-slim-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    bc \
    bison \
    ca-certificates \
    cpio \
    curl \
    flex \
    gcc \
    git \
    gzip \
    libelf-dev \
    libssl-dev \
    make \
    musl-tools \
    python3 \
    qemu-system-arm \
    squashfs-tools \
    xz-utils \
    && rm -rf /var/lib/apt/lists/*

RUN rustup target add aarch64-unknown-linux-musl && rustup component add clippy

WORKDIR /workspace
