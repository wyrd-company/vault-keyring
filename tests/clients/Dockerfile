# The end-to-end tests: the statically linked program with released versions
# of the programs that use it. `task test:clients` builds and runs it.
FROM rust:1.100-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS build
RUN apt-get update && apt-get install --yes --no-install-recommends musl-tools
WORKDIR /src
RUN rustup target add "$(uname -m)-unknown-linux-musl"
COPY Cargo.toml Cargo.lock ./
COPY docs docs
COPY src src
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    target="$(uname -m)-unknown-linux-musl" \
    && cargo build --release --locked --target "$target" \
    && cp "target/$target/release/vault-keyring" /vault-keyring

FROM openbao/openbao:2.7.4@sha256:6e7c059d654591ae0bc342e9d86d7f8e8c63ecc3353d1b7ea9087da302969908 AS openbao

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
ARG TARGETARCH
ARG GH_VERSION=2.108.0
ARG DOCKER_CREDENTIAL_HELPERS_VERSION=0.9.14
COPY tests/clients/checksums.txt /tmp/downloads/
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates curl dbus git libsecret-1-0 libsecret-tools python3-jeepney python3-keyring python3-pytest \
    && cd /tmp/downloads \
    && curl -fsSLO "https://github.com/cli/cli/releases/download/v${GH_VERSION}/gh_${GH_VERSION}_linux_${TARGETARCH}.deb" \
    && curl -fsSLO "https://github.com/docker/docker-credential-helpers/releases/download/v${DOCKER_CREDENTIAL_HELPERS_VERSION}/docker-credential-secretservice-v${DOCKER_CREDENTIAL_HELPERS_VERSION}.linux-${TARGETARCH}" \
    && sha256sum --check --ignore-missing --strict checksums.txt \
    && dpkg --install gh_*.deb \
    && install docker-credential-secretservice-* /usr/local/bin/docker-credential-secretservice \
    && rm -rf /tmp/downloads /var/lib/apt/lists/*
COPY --from=openbao /usr/bin/bao /usr/local/bin/bao
COPY --from=build /vault-keyring /usr/local/bin/vault-keyring
WORKDIR /tests
COPY tests/clients/*.py ./
RUN useradd --create-home tester
USER tester
ENTRYPOINT ["python3", "-m", "pytest", "-p", "no:cacheprovider"]
CMD ["-q"]
