# Contributing to SourceSteward

Use [GitHub Issues](https://github.com/wstein/sourcesteward/issues) for bugs,
questions, and feature requests. Report vulnerabilities through the
[security policy](SECURITY.md).

## Prepare a change

- Create a topic branch from `main`. Fork the repository if needed.
- Make focused [Conventional Commits](https://www.conventionalcommits.org/),
  for example `fix(watch): preserve the branch snapshot on read failure`.
- Run the relevant tests. For changes that write refs, the index, or the
  worktree, use a disposable repository and cover successful and refused writes.
- When CLI help changes, review the generated command-reference test snapshot.

```sh
cargo fmt --check
cargo test --locked
cargo run --locked --quiet --bin stw -- dev command-reference
cargo run --locked --quiet --bin stw -- dev command-reference --write /tmp/stw-command-reference.md
```

## Release notes

Do not edit `CHANGELOG.md`. Its existing `Unreleased` block is frozen input for the next release draft.
Exception: a release Change may maintain the block `Draft of X`; the frozen `Unreleased` block stays unchanged.
Describe each user-visible change in a commit trailer, `User-visible: <one sentence>`; use `Changelog: skip` for changes without user-visible effects.
The workspace tool `scratch/tools/changelog-draft <repo> --since <tag>` drafts release text from landed commits. The owner reviews and publishes that text.

## Propose new behavior

Behavior without a Go counterpart starts as a spike: a script or a test
recipe in the pull request or under `spikes/<tool>/`. The owner accepts it
live. Product code follows after that. A port of Go behavior needs no spike
and names each deviation from the Go behavior. See the [roadmap](ROADMAP.md)
for the order of the milestones.

## Open a pull request

Push your topic branch and open a pull request against `main`. Describe the
change, list the checks you ran, and explain any effects on Git state. Give
the reason for any skipped checks. Address review feedback on the topic branch.
The repository owner merges pull requests and publishes releases.

The command reference is generated from the current CLI during the documentation site build; do not check it in. Its CLI snapshot lives under `tests/snapshots/`. After CLI changes, review the snapshot with `cargo insta review`. Build the site with a matching binary:

```sh
cargo build --locked --bin stw
python3 scripts/build-pages.py /tmp/stw-site --stw "$PWD/target/debug/stw"
```
