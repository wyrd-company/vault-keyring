# Changelog

## 0.1.0

### Breaking

- First release of vault-keyring, a Linux keyring that keeps its entries in OpenBao or HashiCorp Vault.
  
  - **Programs work as they are.** `gh`, Docker's `secretservice` credential helper, `secret-tool`, Python's `keyring` and others reach it through the Secret Service on the D-Bus session bus.
  - **Nothing is on disk.** Every entry is in OpenBao, where a rebuilt machine finds it again.
  - **Machines share the logins you choose.** Signing in, renewing and signing out on one takes effect on all of them, and OpenBao policy decides which machines take part.
  - **A renewed GitHub login is safe** from a machine that still holds the old one.
  - **It runs only while a program uses it.** `vault-keyring register` sets it up, and the session bus starts it.
  - **Install it** with `brew install wyrd-company/tools/vault-keyring` on Linux, x86_64 and aarch64, or from the archives of the GitHub release.
