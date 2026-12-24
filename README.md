<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/user/assets/logo-dark.svg">
    <img src="docs/user/assets/logo.svg" alt="" width="160">
  </picture>
</p>

# vault-keyring

[![CI](https://github.com/wyrd-company/vault-keyring/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/wyrd-company/vault-keyring/actions/workflows/ci.yml?query=branch%3Amain) [![Release](https://img.shields.io/github/v/release/wyrd-company/vault-keyring)](https://github.com/wyrd-company/vault-keyring/releases/latest) [![Documentation](https://img.shields.io/badge/docs-wyrd.foo-A66A00)](https://wyrd.foo/docs/vault-keyring/)

A Linux keyring that keeps its entries in OpenBao or HashiCorp Vault.

Programs such as `gh` keep your logins off the disk when the machine has a keyring. Containers and remote workspaces rarely have one. vault-keyring gives them one that outlives the machine, and lets you sign in once and use the login on every machine you choose.

## Features

- Works with programs as they are, through the Secret Service that Linux programs already use: `gh`, Docker's `secretservice` credential helper, `secret-tool`, Python's `keyring` and others.
- Keeps nothing on disk. Every entry is in OpenBao, where a rebuilt machine finds it again.
- Shares the logins you choose between machines. Signing in, renewing and signing out on one takes effect on all of them, and OpenBao policy decides which machines take part.
- Keeps a machine with an out-of-date GitHub login from deleting the renewed one.
- Runs only while a program uses it. The session bus starts it, and it never asks for a password.

## Prerequisites

- Linux with a D-Bus session bus. `echo $DBUS_SESSION_BUS_ADDRESS` prints its address.
- An OpenBao or HashiCorp Vault server with a KV version 2 secrets engine, and [a policy](https://wyrd.foo/docs/vault-keyring/set-up-openbao) for the machine.

## Install

With [Homebrew](https://brew.sh), on x86_64 and aarch64:

```sh
brew install wyrd-company/tools/vault-keyring
```

From source, with a [Rust toolchain](https://rustup.rs):

```sh
cargo install --locked --git https://github.com/wyrd-company/vault-keyring
```

## Quickstart

Write `~/.config/vault-keyring/config.yml`, with your server's address and a path that only this machine has:

```yaml
vault:
  address: https://openbao.example.com:8200
  auth:
    mode: token
    token:
      file: ~/.vault-token
private:
  mount: kv
  path: keyrings/machines/sample
```

Make it the keyring of the session bus, and save an entry with any program that uses the Secret Service. `secret-tool` is in the `libsecret-tools` package:

```sh
vault-keyring register
printf hunter2 | secret-tool store --label='An example' service example
secret-tool lookup service example
```

## Documentation

- [Getting started](https://wyrd.foo/docs/vault-keyring/getting-started), with a throwaway server
- [Share a GitHub login between machines](https://wyrd.foo/docs/vault-keyring/share-a-github-login)
- [Keep Docker logins in the keyring](https://wyrd.foo/docs/vault-keyring/keep-docker-logins)
- [Where your logins live](https://wyrd.foo/docs/vault-keyring/where-logins-live)
- [Configuration](https://wyrd.foo/docs/vault-keyring/configuration) and [command line](https://wyrd.foo/docs/vault-keyring/command-line)

## What it does not protect against

Every program that runs as you on the machine can read every entry, as with any keyring that is unlocked.

## Credits

- [zbus](https://github.com/z-galaxy/zbus), the D-Bus library, and [RustCrypto](https://github.com/RustCrypto), which encrypts secrets on the bus.
- [oo7](https://github.com/linux-credentials/oo7), a Secret Service in Rust for the desktop.
