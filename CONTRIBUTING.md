# Contributing to vault-keyring

## Reporting an issue

Open an issue at [wyrd-company/vault-keyring](https://github.com/wyrd-company/vault-keyring/issues). Say what you did, what you expected and what happened, and include the output of `vault-keyring --version`. Leave out tokens and logins. Errors and logs of the program never contain them.

## Setting up

Open the repository in its dev container. It installs Rust, Docker, [Task](https://taskfile.dev) and, with `task setup`, the other tools the checks run and the git hooks.

```sh
task setup
```

## Making a change

Branch from `main`. Write commits as [Conventional Commits](https://www.conventionalcommits.org), which the commit-msg hook checks. Open a pull request into `main`. Its description says why the change is needed and how you checked it. A reviewer who is not the author reviews it before it merges.

## Checking a change

`task check` runs the formatting checks, the lints, the tests and the build. It needs `dbus-daemon`, which the tests start on a private address, and Docker.

```sh
task check
```

`task test` runs three groups of tests, and CI runs each as a job of its own:

- `task test:rust` tests the program on private buses, without Docker.
- `task test:openbao` tests the store against an OpenBao development server, which it removes afterwards.
- `task test:clients` runs `gh`, `secret-tool`, Docker's helper and Python's `keyring` against the statically linked program, on private buses that stand for separate machines. A stand-in for GitHub answers `gh`, so no account is needed.

Run one Rust test with `cargo test <name>`, and one client test with `task test:clients -- -k <name>`.
