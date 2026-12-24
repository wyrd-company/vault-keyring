---
title: Keep Docker logins in the keyring
product: vault-keyring
order: 12
---

Without a keyring, `docker login` writes your registry password to `~/.docker/config.json`. Docker's own credential helper sends it to the keyring instead.

## Install the helper

Download `docker-credential-secretservice` for your machine from [its releases](https://github.com/docker/docker-credential-helpers/releases), and put it on your `PATH` under that name, with permission to run. It needs the `libsecret-1-0` package on Debian and Ubuntu.

## Tell Docker to use it

Add this to `~/.docker/config.json`:

```json
{
  "credsStore": "secretservice"
}
```

Then sign in again, which moves the login:

```sh
docker login
```

`~/.docker/config.json` now names the registry and holds no password.

## Share the login between machines

Add a rule for the registry to a [shared store](share-a-github-login.md#add-the-shared-store). This one is for Docker Hub:

```yaml
shared:
  - name: alice
    mount: kv
    path: keyrings/people/alice
    match:
      - service: "gh:_refreshable:*"
        username: alice
      - server: "https://index.docker.io/*"
        username: alice
```

Sign in to Docker once more after adding the rule, so that the login is saved in the shared store.

For another registry, use its address. `docker-credential-secretservice list` prints it after `Registry credentials for` once you have signed in.
