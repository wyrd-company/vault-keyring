---
title: Install vault-keyring
product: vault-keyring
order: 10
install: true
---

vault-keyring runs on Linux, on x86_64 and aarch64. The program is statically linked and needs no other package.

## Install the program

With [Homebrew](https://brew.sh):

```sh
brew install wyrd-company/tools/vault-keyring
```

From source, with a [Rust toolchain](https://rustup.rs):

```sh
cargo install --locked --git https://github.com/wyrd-company/vault-keyring
```

## Check that there is a session bus

Programs reach a keyring over the D-Bus session bus. A desktop always has one. A container often does not:

```sh
echo "$DBUS_SESSION_BUS_ADDRESS"
```

If that prints nothing, install D-Bus, which is the `dbus` package on Debian and Ubuntu, and start a bus:

```sh
export DBUS_SESSION_BUS_ADDRESS="unix:path=$HOME/.dbus-session"
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --fork
```

Every program that uses the keyring needs the same `DBUS_SESSION_BUS_ADDRESS`, so set it in your shell's startup file, and start the bus when the container starts.

## Configure and register it

Write `~/.config/vault-keyring/config.yml`. [This example](examples/config.yml) has every part of one, and your OpenBao administrator knows the address and the paths ([Set up OpenBao](set-up-openbao.md)). Then make vault-keyring the keyring of the bus:

```sh
vault-keyring register
```

`register` reads the configuration files alone, because the bus starts the keyring with an environment of its own. It refuses when another program is already the keyring. Run it again after you move the program.

## Check that it works

Any program that uses the Secret Service can try it. `secret-tool` is in the `libsecret-tools` package on Debian and Ubuntu:

```sh
printf hunter2 | secret-tool store --label='A test' service test
secret-tool lookup service test
secret-tool clear service test
```

The second command prints `hunter2`.

## Remove it

Delete the registration, then uninstall the program. The logins stay in OpenBao.

```sh
rm ~/.local/share/dbus-1/services/org.freedesktop.secrets.service
```
