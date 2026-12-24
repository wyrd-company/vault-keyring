---
title: Share a GitHub login between machines
product: vault-keyring
order: 11
---

Sign in to `gh` once and use the login on every machine you choose. Renewing it or signing out on one machine takes effect on all of them.

Each machine needs vault-keyring, and [an OpenBao policy](set-up-openbao.md#grant-a-shared-store) that grants it the shared store.

## Add the shared store

Add this to `~/.config/vault-keyring/config.yml` on every machine, with your GitHub user name in place of `alice`:

```yaml
shared:
  - name: alice
    mount: kv
    path: keyrings/people/alice
    match:
      - service: "gh:_refreshable:*"
        username: alice
```

The same lines can go on machines that OpenBao does not grant the store. There, `gh` logins stay in the machine's private store.

A keyring that is already running keeps its settings until it has been idle for a minute.

## Sign in on one machine

```sh
gh auth login
```

Use the login that `gh` offers by default. One made with `gh auth login --no-expiring` is of another kind, and stays on its machine.

## Name the account on the others

`gh` looks for a login only for accounts it knows. On each of the other machines, write `~/.config/gh/hosts.yml`. It holds the name of the account and no login:

```yaml
github.com:
  user: alice
  users:
    alice:
```

Check it:

```sh
gh auth status
```

## Sign out everywhere

```sh
gh auth logout
```

If another machine renews the login at the same moment, the login can stay, although `gh` reports success. This tells you: it prints nothing when the login is gone.

```sh
secret-tool lookup service gh:_refreshable:github.com username alice
```

If it prints a login, remove it on any machine that has the shared store:

```sh
secret-tool clear service gh:_refreshable:github.com username alice
```

That removes the login from the keyring and does not revoke it. To revoke it, open **Settings → Applications → Authorized OAuth Apps** on GitHub and revoke GitHub CLI.
