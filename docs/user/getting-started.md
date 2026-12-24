---
title: Getting started
product: vault-keyring
order: 0
---

In this tutorial we give a Linux machine a keyring, save a password in it, and find that password in OpenBao. We use a throwaway OpenBao server, so nothing real is at stake. It takes about five minutes.

Before we start, we need:

- `vault-keyring`, and a session bus for it to answer on ([Install vault-keyring](install.md) covers both);
- `secret-tool`, a small program that saves and reads passwords. On Debian and Ubuntu it is in the `libsecret-tools` package;
- Docker, to run the server.

## Start an OpenBao server

First we start a development server. It keeps everything in memory and forgets it when it stops.

```sh
docker run --detach --rm --name tutorial-openbao --publish 127.0.0.1:8200:8200 openbao/openbao:2.7.4 server -dev -dev-root-token-id=tutorial -dev-listen-address=0.0.0.0:8200
```

## Tell the keyring about it

Now we write the configuration. It names the server, how to sign in to it, and a path for this machine's entries. If you already have a `~/.config/vault-keyring/config.yml`, move it aside first.

```sh
mkdir -p ~/.config/vault-keyring
cat > ~/.config/vault-keyring/config.yml <<'END'
vault:
  address: http://127.0.0.1:8200
  auth:
    mode: token
    token:
      value: tutorial
private:
  mount: secret
  path: keyrings/machines/tutorial
END
```

A token in the file itself is fine for a server that lives for five minutes. [The configuration reference](configuration.md#vaultauth) lists the better places for a real one.

We check what we wrote:

```sh
vault-keyring config validate
```

It answers that the configuration is valid and names the file it read.

## Register the keyring

Now we make it the keyring of our session bus:

```sh
vault-keyring register
```

The bus starts the keyring once, to show that it can. From now on the bus starts it whenever a program needs it, and it stops when it is idle.

## Save a password

We save a password as any program would, without mentioning OpenBao:

```sh
printf hunter2 | secret-tool store --label='An example' service example
```

And we read it back:

```sh
secret-tool lookup service example
```

```text
hunter2
```

## Find it in OpenBao

The password is not on this machine. We ask the server what it holds:

```sh
docker exec --env BAO_ADDR=http://127.0.0.1:8200 --env BAO_TOKEN=tutorial tutorial-openbao bao kv list -mount=secret keyrings/machines/tutorial
```

It lists one entry, whose name is an `i` and a row of letters and digits. That is our password. A new machine with the same configuration would find it there.

## Clean up

We remove the entry, the server, the registration and the configuration:

```sh
secret-tool clear service example
docker stop tutorial-openbao
rm ~/.local/share/dbus-1/services/org.freedesktop.secrets.service ~/.config/vault-keyring/config.yml
```

We gave a machine a keyring that keeps nothing on the machine itself. Next, [set up a real OpenBao server](set-up-openbao.md) for it, or read [where your logins live](where-logins-live.md).
