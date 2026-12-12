# Builds the .deb on the Ubuntu release it is meant for, so that it links
# against that release's libraries. Run packaging/deb/build.sh.
FROM ubuntu:26.04 AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates curl dpkg-dev pkg-config \
    libadwaita-1-dev libgtk-4-dev libpulse-dev
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --no-modify-path --default-toolchain none
WORKDIR /src
COPY rust-toolchain.toml .
RUN rustup toolchain install && cargo install --locked cargo-deb@3.8.0
COPY . .
RUN cargo deb --locked --output /out/

FROM scratch
COPY --from=build /out/ /
