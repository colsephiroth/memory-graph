# Builds one program with nothing around it: no shell, no package manager.
#
#   docker build -t memory-graph .
FROM rust:1.100-alpine AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
# Add "meaning" here to include search by meaning.
RUN cargo build --release --locked --features server && mkdir /empty

FROM scratch
COPY --from=build /src/target/release/memory-graph /memory-graph
# Gives a new volume the right owner.
COPY --from=build --chown=10001:10001 /empty /data
USER 10001:10001
ENV MEMORY_GRAPH_DIR=/data/memories MEMORY_GRAPH_LISTEN=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/memory-graph"]
CMD ["serve"]
