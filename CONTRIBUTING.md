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

## Recording a change for the release notes

[Intentional](https://intentional.foo) manages versions and changelogs. A change that a user would notice carries a change intent, committed with it. The intent says how significant the change is, and what the changelog says about it:

```sh
intentional add --release-unit vault-keyring:minor --message "Say what the user can now do."
```

Name the release unit that changed, and repeat `--release-unit` when both did:

- `vault-keyring` is the program.
- `vault-keyring-docs` is `docs/user/`. Neither unit raises the version of the other. An intent for the documentation alone needs a released program: before the first release, add both.

`major` breaks compatibility, `minor` adds something and `patch` fixes something. Before 1.0.0, `major` raises the second number of the version, and the other two raise the third. `intentional status` shows what is pending.

## Releasing

**Merging a change that carries an intent releases it.** When CI succeeds on `main` and an intent is pending, `version.yml` writes the versions and the changelogs, commits and tags them, and starts `release.yml`.

- For the program, that builds a static program for x86_64 and aarch64, tests both on their own architecture, tests the Homebrew formula, and then publishes the GitHub Release, the formula in [homebrew-tools](https://github.com/wyrd-company/homebrew-tools) and the product page on [wyrd.foo](https://wyrd.foo/tools/vault-keyring).
- For the documentation alone, it publishes the pages on wyrd.foo and a GitHub Release with the notes.

`rehearse.yml` builds and tests the program as a release does, without publishing, for a pull request that changes the program or the release, and every week.

To retry a release that failed for a passing reason, re-run its failed jobs. To give one up, run the **Abandon release** workflow on `main` with its tag, and fix the problem in a new version. Never move or delete a pushed tag.

The [release chain template](https://intentional.foo/docs/release/release-chain/) writes most of the workflows, and `.toha.json` records the answers it was given. Ours are the actions `build-release`, `smoke-release` and `homebrew-formula`, and the workflow `publish-docs.yml`. Take a newer template with this, and never edit its files by hand:

```sh
toha apply gh:wyrd-company/intentional-release#templates/release-chain . --update
```

One file is an exception. Renovate moves the version of Intentional in `.github/actions/intentional/action.yml`, and the template leaves it alone.

Publishing uses three organization secrets: `FORMULAE_PUBLISH_KEY` for the formula, and `WYRD_TOOLS_DOCS_PUBLISHER_APP_ID` and `WYRD_TOOLS_DOCS_PUBLISHER_PRIVATE_KEY` for wyrd.foo.

After `scripts/brand/package.json` changes, the next `intentional init` asks again whether it is released. It is not: resolve it as `kind: excluded`.
