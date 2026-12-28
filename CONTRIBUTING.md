# Contributing

Thanks for your interest. This is a small Soroban contract repository; the
conventions below exist so that review stays fast and `main` stays releasable.

Participation is governed by our
[Code of Conduct](CODE_OF_CONDUCT.md) ([Contributor Covenant](https://www.contributor-covenant.org)
2.1). Conduct concerns are reported privately, through the same form as
security reports — not in a public issue.

Security problems are the one exception to everything here — **do not** open a
public issue or PR for them. Follow [SECURITY.md](SECURITY.md) instead.

## Before you write code: get the issue assigned

**Every change starts from an issue, and the issue must be assigned to you
before you start.**

1. Find an open issue, or open one ([bug report](.github/ISSUE_TEMPLATE/bug_report.yml)
   or [task](.github/ISSUE_TEMPLATE/task.yml)).
2. Comment asking for it, and wait to be assigned.
3. Only then start work, and reference the issue from your PR.

This is not bureaucracy for its own sake: it prevents two people silently
building the same thing, and it is where the *approach* gets agreed. A PR that
changes the contract interface, the storage layout or the error codes is much
harder to redirect once written, so the design conversation belongs on the
issue first.

**Unsolicited PRs with no assigned issue may be closed without review.** If
you have already written the code, say so in the issue — nobody will ask you
to throw it away.

Typo and documentation fixes are exempt. Open the PR directly.

### Questions

**Ask in a comment on the issue you want to work on.** There is no separate
forum — GitHub Discussions is not enabled on this repository — and that is
deliberate: a question about a change and the change itself belong in the same
thread, where the answer stays attached to the work it affected.

If your question is not about any existing issue, open a
[task](.github/ISSUE_TEMPLATE/task.yml) describing what you are trying to do.
"I want to understand X before proposing a change" is a perfectly good task.

Anything that touches security goes to [SECURITY.md](SECURITY.md) instead,
even if it is only a question.

## Toolchain

| Tool | Version |
|---|---|
| Rust | **1.95.0** — CI pins this exact version; `soroban-sdk` 29 needs ≥ 1.91 |
| Target | `wasm32v1-none` |
| [stellar-cli](https://github.com/stellar/stellar-cli) | **26.0.0** — the version the contract is verified against |

```sh
rustup toolchain install 1.95.0
rustup target add wasm32v1-none --toolchain 1.95.0
rustup component add rustfmt clippy --toolchain 1.95.0
```

The Rust version is pinned so that a new stable release cannot turn a green PR
red without a deliberate bump. If you need a newer compiler, change the pin in
[.github/workflows/ci.yml](.github/workflows/ci.yml) in its own commit and say
why.

## Build and test

Run all six locally before you push. These are what CI runs, so a clean run
here means a green PR:

```sh
cargo fmt --all --check                          # formatting
cargo clippy --all-targets --all-features -- -D warnings   # lints, warnings are errors
cargo test --all-features                        # the test suite
cargo audit                                      # dependency advisories
stellar contract build                           # the deployable wasm
cargo test --all-features -- --ignored           # tests against the built wasm
```

Notes:

- **`-D warnings` means a warning fails the build.** Fix it rather than
  `#[allow]`-ing it; if an `allow` is genuinely right, comment why.
- `cargo fmt --all --check` only reports. Use `cargo fmt --all` to apply.
- `cargo test` regenerates `test_snapshots/`. That directory is ignored — do
  not add snapshot churn to your diff.
- `cargo audit` has two declared exceptions in [.cargo/audit.toml](.cargo/audit.toml),
  with their justifications: RUSTSEC-2026-0387 (`crypto-bigint`; revisit once
  `soroban-sdk` moves to `elliptic-curve` 0.14) and RUSTSEC-2026-0620
  (`curve25519-dalek` 4.1.3 only: 5.1.0 has the fix, 4.x has none, and the
  5.0.0 copy is gone from `Cargo.lock`. 4.1.3 compiles the affected AVX-512
  backend only on nightly, and CI uses stable; revisit 2027-02-28). Neither
  crate is in the wasm dependency graph. Add a new one only with a comment
  explaining why the advisory cannot reach the deployed wasm.
- `stellar contract build` must succeed, because `cargo test` compiles for the
  host and can pass while the wasm target fails.
- The `--ignored` tests in `src/test_wasm.rs` deploy the wasm that `stellar
  contract build` just wrote, so run them after it. They prove what the unit
  tests cannot, such as the constructor requiring the admin's signature.

CI additionally prints the wasm interface and size on every PR. Check that
diff if you did not intend an interface change.

## Coverage

Coverage is not a CI gate, but check it when you add or change a code path.
It uses [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov):

```sh
rustup component add llvm-tools --toolchain 1.95.0
cargo install cargo-llvm-cov --locked
```

From the repository root:

```sh
# Summary for the contract, without the test files
cargo llvm-cov -p disbursement-vault --summary-only --ignore-filename-regex 'src/test(_wasm)?\.rs'

# The same, plus the line numbers that never ran
cargo llvm-cov -p disbursement-vault --summary-only --ignore-filename-regex 'src/test(_wasm)?\.rs' --show-missing-lines

# Line-by-line HTML report in target/llvm-cov/html/
cargo llvm-cov -p disbursement-vault --html --ignore-filename-regex 'src/test(_wasm)?\.rs'
```

The first run builds an instrumented copy of the crate under `target/` and
takes about two minutes. Later runs take seconds.

Current numbers, measured **2026-12-03** (cargo-llvm-cov 0.8.7, Rust
1.95.0, re-verified against `main` after the budget-report, error-reference
and property-test additions — unchanged from the first measurement, since
none of those added a line to `lib.rs`, `storage.rs` or `types.rs`):

| File | Lines | Regions | Functions |
|---|---|---|---|
| `lib.rs` | 178 / 179 (99.44%) | 311 / 316 (98.42%) | 15 / 15 |
| `storage.rs` | 50 / 50 (100%) | 57 / 57 (100%) | 10 / 10 |
| `types.rs` | 0 / 4 | 0 / 4 | 0 / 4 |

Everything not covered, and why:

- **`lib.rs:180`,** the `Cancelled` arm in `claim`. It cannot be reached on
  chain: `claim` rejects any call at or after the deadline before it reads the
  status, and `cancel` only works at or after the deadline. It is kept as
  defensive code; see
  [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md#defensive-code-the-cancelled-arm-in-claim).
- **Four `?` exits on checked arithmetic,** in `claim` (both the
  `total_allocated` subtraction and the `total_claimed` addition), `cancel` and
  `withdraw`. These are the only missed regions on lines that otherwise ran.
  The threat model lists them as untested.
- **The four `types.rs` lines** are `#[contracttype]` attributes. They count
  functions the macro generates that the tests never call, not code in this
  repository.

If your change adds an uncovered line or region, either test it or say in the
PR why it cannot be reached.

## Tests are required

**A PR that changes contract behaviour must include tests, in the same PR.**
It will not be merged without them. Tests live in
[contracts/disbursement-vault/src/test.rs](contracts/disbursement-vault/src/test.rs).

What "adequate" means here:

| Change | Expected test |
|---|---|
| New entry point | Success path, plus every error it can return |
| New error variant | A test asserting that exact variant, not just "it failed" |
| Bug fix | A test that fails before the fix and passes after |
| Auth change | That the wrong caller is rejected — `register_records_the_admin_as_the_authorizer` is the pattern |
| Anything touching balances | That the backing invariant `total_allocated <= token.balance(contract)` still holds |

Assert on the specific error, not merely that the call failed — a test that
accepts any failure will keep passing after the contract starts failing for a
different reason. Follow the existing naming style: a sentence describing the
behaviour, like `withdraw_cannot_touch_a_pending_allocation`.

Documentation-only PRs need no tests.

## Branches

Branch from `main`, and name it `<type>/<short-kebab-summary>` using the same
types as commits:

```
feat/claim-batching
fix/deadline-off-by-one
docs/repo-health
```

`main` is protected: it takes no direct pushes, and both CI checks must pass
before a PR can merge. Never force-push a branch someone else is reviewing or
building on.

## Commits

[Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/):

```
<type>(<optional scope>): <imperative summary>

<body: why, not what>
```

Types in use here, with real examples from this repository:

| Type | Example |
|---|---|
| `feat` | `feat(vault): implement disbursement vault contract` |
| `fix` | `fix(vault): reject a zero-amount registration` |
| `test` | `test(vault): cover every branch and error variant` |
| `docs` | `docs: add disbursement vault design document` |
| `ci` | `ci: run quality gates on every pull request` |
| `chore` | `chore(deps): upgrade soroban-sdk 25 -> 29.0.1` |

Scopes seen so far: `vault`, `bindings`, `deps`, `audit`.

- Imperative mood: "add", not "added" or "adds".
- Keep the subject under ~72 characters and do not end it with a period.
- **Prefer several small commits over one large one.** One commit should do one
  thing, so it can be read, reverted or bisected on its own.
- Use the body for *why*. The diff already says what changed; what a reviewer
  cannot reconstruct is the reasoning and the alternatives you rejected.
- Mark a breaking interface change with `!` — `feat(vault)!: ...` — and explain
  the migration in the body. Error codes are append-only and must never be
  renumbered.

## Pull requests

Fill in the [template](.github/pull_request_template.md). Keep the description
current as you push changes — a stale description is worse than a short one.

To merge:

- Both CI checks (**fmt, clippy, test, build** and **cargo audit**) green on
  the latest commit. A PR with a failing or still-running check is not merged.
- The branch up to date with `main`.
- No unresolved review comments.
- Linked to its issue.

Merges are **squash merges** with a conventional-commit title, so one PR
becomes one commit on `main`. Delete the branch afterwards. Keep your PR small
enough to review in one sitting; if it has grown, split it.

## Never commit secrets

No keys, seeds, secrets or mnemonics in code, tests, fixtures, logs, commit
messages or PR text. Not even expired or testnet ones — a key that looks real
costs a reviewer time to rule out, and habits transfer to mainnet keys.

Signing goes through the stellar-cli identity store, referenced by name via
`--source`. For a test fixture that needs a key-shaped string, build an
obviously invalid one (e.g. `"S" + "A".repeat(55)`) rather than pasting a real
keypair.

Secret scanning and push protection are enabled on this repository, but treat
them as a safety net, not a check.

## Layout

```text
contracts/disbursement-vault/src/
├── lib.rs       # entry points
├── types.rs     # Config, Allocation, AllocationStatus, DataKey
├── error.rs     # #[contracterror] enum — append-only
├── events.rs    # #[contractevent] structs
├── storage.rs   # storage accessors and TTL policy
└── test.rs      # the test suite
```

`bindings/disbursement-vault/` is **generated** by
`stellar contract bindings typescript`. Do not hand-edit it; change the
contract interface and regenerate, in the same PR.

Design rationale — storage layout, error taxonomy, TTL strategy, and the
boundary decisions — is in [docs/DESIGN.md](docs/DESIGN.md). Update it in the
same PR when you change one of those.

[docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) cites a guard and a test for each
thing the contract prevents. Update it in the same PR when you rename,
remove or change one of those. Do the same for
[docs/EVENTS.md](docs/EVENTS.md) when you change an event.
