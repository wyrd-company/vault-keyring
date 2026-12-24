# vault-keyring

vault-keyring is an operating system keyring for Linux that keeps its entries in OpenBao. Programs reach it through the freedesktop.org Secret Service on the D-Bus session bus. One Rust binary answers the bus, and its other commands register it and inspect its configuration.

## Why this exists

- A container or a remote workspace has no keyring, so programs keep logins in plain files or lose them at every rebuild.
- A login copied between machines breaks when one of them renews it.
- A secret vault such as OpenBao is where secrets are kept. The logins that programs save belong there too, not in a second place of their own.

## Outcomes

- Programs work unmodified.
- The keyring writes no login to the machine's disk.
- One machine cannot read another's private logins. OpenBao policy alone decides which machines share what.
- Nothing waits for an unlock prompt, and nothing runs while no program uses the keyring.
- A store that cannot answer is an error, and never reads as an entry that does not exist.

## Glossary

- [Entry](docs/terms/entry.yml): one login, called an item in the code.
- [Machine](docs/terms/machine.yml): one place with a session bus and access to OpenBao of its own.
- [Store](docs/terms/store.yml): a path in OpenBao that holds entries.
- [Private store](docs/terms/private-store.yml): the store that belongs to one machine.
- [Shared store](docs/terms/shared-store.yml): a store that several machines use, for the entries that match its rules.

## Orient

[docs/technical-designs/architecture.yml](docs/technical-designs/architecture.yml) says how it works and why, and maps the modules.

```tree
.
├── DESIGN.md         # The brand: colours, type and the mark
├── docs/user/        # What wyrd.foo publishes: guides, and a generated reference
├── scripts/brand/    # Writes the logo, favicon and social images from DESIGN.md
├── src/              # Modules as the design maps them
└── tests/clients/    # End-to-end tests with real programs, in a container
```

- Checks: `task check`, which needs Docker. [CONTRIBUTING.md](CONTRIBUTING.md) has the rest.
- The reference pages: change the program or the configuration schema and run `task docs:generate`. Never edit the pages.
- Brand assets: change `DESIGN.md` or `scripts/brand/generate.mjs` and run `task brand`. Never edit the assets.
- The README shows no demo recording, an exception to our repository standard that the owner approved. People use the keyring through other programs, so it has no interface of its own to show.

## Thar be Dragons

- Never point a test at a real OpenBao server or at the session bus you work in. `BAO_ADDR` and `DBUS_SESSION_BUS_ADDRESS` in your shell may name both. The tests start their own.
- Merging a change with a pending intent in `.intentional/intents/` publishes a release. [CONTRIBUTING.md](CONTRIBUTING.md#releasing) says how.
- The repository is public. Keep the names of real machines, people and internal services out of it.
