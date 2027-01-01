# A hub for others, on a computer of one's own. What has to stand in front of it is in README.md.
FROM rust:1-slim AS build
WORKDIR /knujia
COPY . .
RUN cargo build --release --locked -p knujia

FROM debian:stable-slim
# For projects that come from Git, and for whoever clones them.
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates && rm -rf /var/lib/apt/lists/* \
  && useradd --create-home hub && install -d -o hub -g hub /home/hub/.knujia
COPY --from=build /knujia/target/release/knujia /usr/local/bin/
USER hub
VOLUME /home/hub/.knujia
ENTRYPOINT ["knujia", "serve", "--host", "0.0.0.0", "--port", "7420"]
