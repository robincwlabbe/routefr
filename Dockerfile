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
#
# The image holds the binaries and the C libraries they load, nothing else:
# no shell, no package manager. To look inside a running container, use
# `docker debug`, or `docker cp` to take files out.

FROM rust:1.100-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked -p routefr-server -p routefr-osm -p routefr-geocode
# /image is the root of the image: the binaries without their debug
# information, the libraries they load at the same paths as here with their
# licenses, a user, and /data.
COPY LICENSE-MIT LICENSE-APACHE /image/usr/share/doc/routefr/
RUN mkdir -p /image/usr/local/bin /image/etc /image/data /image/tmp \
 && for b in routefr-server routefr-load routefr-osm routefr-geocode; do \
        strip --strip-debug -o "/image/usr/local/bin/$b" "target/release/$b" || exit 1; \
    done \
 && ldd /image/usr/local/bin/* | grep -o '/[^ ]*\.so[^ ]*' | sort -u \
    | while read -r lib; do \
        mkdir -p "/image$(dirname "$lib")" && cp -L "$lib" "/image$lib" || exit 1; \
    done \
 && for p in libc6 libgcc-s1; do \
        mkdir -p "/image/usr/share/doc/$p" \
        && cp -L "/usr/share/doc/$p/copyright" "/image/usr/share/doc/$p/" || exit 1; \
    done \
 && echo 'routefr:x:10001:10001::/data:/sbin/nologin' > /image/etc/passwd \
 && echo 'routefr:x:10001:' > /image/etc/group \
 && chown 10001:10001 /image/data && chmod 1777 /image/tmp

FROM scratch
LABEL org.opencontainers.image.title="routefr" \
      org.opencontainers.image.description="routefr: road routing engine for France on OpenStreetMap (binaries, no data)" \
      org.opencontainers.image.source="https://github.com/robincwlabbe/routefr" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"
COPY --from=build /image/ /
ENV PATH=/usr/local/bin
USER 10001:10001
WORKDIR /data
EXPOSE 8080
ENTRYPOINT ["routefr-server", "--addr", "0.0.0.0:8080"]
CMD ["--help"]
