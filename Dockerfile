# routefr binaries in a small image: routefr-server (the HTTP API, the
# entry point), routefr-osm (import), routefr-geocode (address index) and
# routefr-load (load test).
#
#   docker build -t routefr .     (or use ghcr.io/robincwlabbe/routefr, published for each version)
#   docker run --rm -v "$PWD/data:/data" --entrypoint routefr-osm routefr \
#       import /data/osm/monaco-latest.osm.pbf /data/graphs/monaco.graph
#   docker run --rm -v "$PWD/data:/data" -p 8080:8080 routefr /data/graphs/monaco.graph
#
# The server listens on 0.0.0.0:8080 in the container; its other options
# follow the graph (see routefr-server --help).

FROM rust:1.100-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked -p routefr-server -p routefr-osm -p routefr-geocode \
 && mkdir /out \
 && cp target/release/routefr-server target/release/routefr-load \
       target/release/routefr-osm target/release/routefr-geocode /out/

FROM debian:bookworm-slim
LABEL org.opencontainers.image.title="routefr" \
      org.opencontainers.image.description="routefr: road routing engine for France on OpenStreetMap (binaries, no data)" \
      org.opencontainers.image.source="https://github.com/robincwlabbe/routefr" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"
RUN useradd --system --uid 10001 --no-create-home routefr \
 && mkdir /data && chown routefr /data
COPY --from=build /out/ /usr/local/bin/
USER routefr
WORKDIR /data
EXPOSE 8080
ENTRYPOINT ["routefr-server", "--addr", "0.0.0.0:8080"]
CMD ["--help"]
