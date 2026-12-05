# rust:1.98.0-slim, same digest as docker/Dockerfile.test
FROM rust@sha256:17d1ba895198f9934c6314ec5346a0d5115372f3243390c3d731e242f35c2f27
RUN apt-get update && apt-get install --yes --no-install-recommends \
      build-essential ca-certificates curl eatmydata groff-base hyperfine jq time strace valgrind \
      linux-perf libfreetype6-dev libglib2.0-dev libpango1.0-dev libpng-dev libxml2-dev pkg-config python3 \
    && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL https://github.com/oetiker/rrdtool-1.x/releases/download/v1.11.0/rrdtool-1.11.0.tar.gz -o /tmp/r.tgz \
    && echo '24c345b5c077c1b2b2fcbc1a364f1da051650fb6743ad5213096adc04c862ed4  /tmp/r.tgz' | sha256sum --check \
    && tar -xzf /tmp/r.tgz -C /tmp && cd /tmp/rrdtool-1.11.0 \
    && ./configure --prefix=/usr/local --disable-perl --disable-python --disable-ruby --disable-lua --disable-tcl \
    && make -j"$(nproc)" && make install && ldconfig && rm -rf /tmp/rrdtool-1.11.0 /tmp/r.tgz
