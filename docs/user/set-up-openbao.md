---
title: Set up OpenBao
product: vault-keyring
order: 20
---

vault-keyring needs a KV version 2 secrets engine and a policy for each machine. The steps are the same for HashiCorp Vault.

## Enable the secrets engine

If the server has no KV version 2 engine, enable one. The examples below call it `kv`:

```sh
bao secrets enable -path=kv -version=2 kv
```

## Grant a private store

Give a machine these grants for its private store. The path is the machine's own, and no other machine gets it:

```hcl
path "kv/data/keyrings/machines/sample/*" {
  capabilities = ["create", "read", "update"]
}

path "kv/metadata/keyrings/machines/sample/*" {
  capabilities = ["create", "update", "list"]
}
```

## Grant a shared store

Add the same two for each store that the machine shares with others, with that store's path:

```hcl
path "kv/data/keyrings/people/alice/*" {
  capabilities = ["create", "read", "update"]
}

path "kv/metadata/keyrings/people/alice/*" {
  capabilities = ["create", "update", "list"]
}
```

The configuration can name shared stores that a machine is not granted. The keyring keeps those logins in the private store there, so every machine can have the same configuration.

The keyring never needs `delete`. It replaces a deleted entry with a marker that holds no secret, and it keeps one version of each entry, so a replaced or deleted secret cannot be read again.

## Let the machine sign in

The keyring signs in with a token, which it reads from a file or a command, or it uses a Unix socket that signs in for it, such as an OpenBao proxy with automatic authentication. [The configuration reference](configuration.md#vaultauth) lists the settings. Attach the policy to the token or to the proxy's role.

## Check the grants

On the machine, with the same sign-in, this lists the private store. A new store has no value to show, and `permission denied` means that a grant is missing:

```sh
bao kv list -mount=kv keyrings/machines/sample
```

## Take access away

To take a shared store away from a machine, remove its two grants.

To remove every login in a store, delete its metadata, such as `bao kv metadata delete -mount=kv keyrings/people/alice/<entry>` for each entry that `bao kv list -mount=kv keyrings/people/alice` prints. That removes the logins from the keyring and does not revoke them at the service they are for.
