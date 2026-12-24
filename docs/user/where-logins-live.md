---
title: Where your logins live
product: vault-keyring
order: 13
---

Many Linux programs ask the operating system's keyring to keep a login for them. They do it through the Secret Service, an interface on the D-Bus session bus. On a desktop, the keyring is an encrypted file that your password unlocks. vault-keyring answers the same requests and keeps the entries in OpenBao, so programs need no change, and the logins are where the rest of your secrets are.

![Two machines beside OpenBao. Each is joined to its own private store, and both are joined to one shared store.](assets/stores.png)

## Private and shared stores

A store is a path in OpenBao. Every machine has a **private store** that no other machine can read. It can also use **shared stores**, each with rules that say which logins belong there, such as "the GitHub login of `alice`". A login goes to the first shared store whose rule matches it, and to the private store otherwise.

Two things have to agree before a machine shares a login: its configuration names the store, and OpenBao's policy grants it. Policy alone is what protects the store. The configuration can therefore be the same everywhere, and a machine without the grant keeps such logins to itself.

A login is read only from the store its rule names. If you sign in on a machine before it is granted a shared store, that older private login is not used afterwards.

## What happens when a login is renewed

A GitHub login renews itself with a token that works once. When two machines have copies, the first one to renew leaves the other with a dead login. Here they have the same entry and not copies, so the renewed login is there for both.

Two machines can still try to renew at the same moment. GitHub refuses the second, and `gh` then deletes the login it thinks is dead. The keyring refuses that deletion when the entry has changed since that program read it, so the renewed login stays.

The cost is that signing out can lose to a renewal in the same way. [Sign out everywhere](share-a-github-login.md#sign-out-everywhere) shows how to check.

## When the keyring runs

The session bus starts the keyring when a program first asks for it, and it exits after a minute without use. Nothing is written to the machine's disk, and nothing is remembered between runs. Every request reads OpenBao again, so a login that another machine saved is there at once.

If OpenBao cannot be reached, the request fails with an error. The keyring never says that a login does not exist when it could not look.

## What it does not protect against

- **Programs that run as you.** Each of them can read every entry, as with any unlocked keyring.
- **Being offline.** Without OpenBao there are no logins.
- **Machines that share a store.** Each of them can read, replace and delete every login in it.

Deleting an entry overwrites it in OpenBao, and only the current version of an entry is kept. It does not revoke the login at the service it is for.
