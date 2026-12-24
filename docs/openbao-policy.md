# OpenBao policy

vault-keyring needs a KV version 2 secrets engine and a policy for each machine. The policy grants the machine its private store, and the shared stores that you give it. The configuration can name shared stores that a machine is not granted: the keyring keeps those logins in the private store there.

Give a machine these grants for its private store. The path is the machine's own, and no other machine gets it:

```hcl
path "kv/data/keyrings/machines/sample/*" {
  capabilities = ["create", "read", "update"]
}

path "kv/metadata/keyrings/machines/sample/*" {
  capabilities = ["create", "update", "list"]
}
```

Add the same two for each shared store, with that store's path:

```hcl
path "kv/data/keyrings/people/alice/*" {
  capabilities = ["create", "read", "update"]
}

path "kv/metadata/keyrings/people/alice/*" {
  capabilities = ["create", "update", "list"]
}
```

The keyring never needs `delete`. It replaces a deleted entry with a marker that holds no secret, and it keeps one version of each entry, so a replaced or deleted secret cannot be read again.

To take a shared store away from a machine, remove its two grants. To remove every login in a store, delete its metadata, such as `bao kv metadata delete -mount=kv keyrings/people/alice/<entry>` for each entry that `bao kv list -mount=kv keyrings/people/alice` prints. That removes the logins from the keyring and does not revoke them at the service they are for.
