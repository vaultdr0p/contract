# Changelog

All notable changes to the disbursement vault contract. Versions follow
[Semantic Versioning](https://semver.org/); before 1.0.0, a breaking change
bumps the minor version.

## Unreleased

### Added

- **Weekly dependency audit.** `cargo audit` now also runs on a schedule
  (`.github/workflows/audit.yml`), so a new advisory is caught without waiting
  for the next pull request. CI only; the wasm is unchanged. See
  [SECURITY.md](SECURITY.md#automated-scans).

### Security

- **`curve25519-dalek` 5.0.0 removed from `Cargo.lock`** (RUSTSEC-2026-0620).
  The audit exception now covers only 4.1.3, which has no fix. Test and
  simulation dependency only; the wasm is unchanged.

## 0.1.0 (2026-12-03)

A constructor-based init, replacing the front-runnable `initialize` call,
plus the CI and documentation an external reviewer needs to check this
release against the deployed vault: a threat model, an event schema, a
full error reference checked against the test suite, a per-function
resource budget report, and property-based tests of the safety invariant.
The wasm itself has not changed since the `9c7b3d4` build below — everything
added after it is test, CI or documentation only.

### Breaking

- **`initialize` is replaced by a constructor.** `__constructor(admin, token,
  deadline)` runs in the same transaction as the deploy. This closes the window
  in which anyone could call `initialize` on a freshly deployed vault and make
  themselves admin. Constructor arguments go after `--` in `stellar contract
  deploy`; see the README.
- **A new deployment is required.** The contract has no upgrade path, so an
  existing v0.0.0 vault cannot become v0.1.0. Deploy a new vault, which gets a
  new contract ID, and point clients at it. Regenerate the TypeScript
  bindings: `initialize` is gone, and `deploy` takes the constructor arguments.
- **Error reporting at deploy.** An invalid deadline still fails with
  `InvalidDeadline` (4) inside the contract, but the host reports a failed
  constructor to the deployer as `Error(Context, InvalidAction)`. Code 4
  appears only in the diagnostic events.

### Unchanged

- Every other function, its arguments, and its return type.
- All six events and their encoding. `initialized` is now emitted by the
  constructor, inside the deploy transaction.
- Error codes: none removed or renumbered. `AlreadyInitialized` (1) is no
  longer returned, and `NotInitialized` (2) is only defensive on a deployed
  v0.1.0 vault. A legacy vault can still return both.

### Deployed

- Testnet: `CDJGWM7I3L4MJJ673AW2O5GX35Y7Z2DKPMGE4HWZFIMXMTI7KECWF2TN`, wasm hash `0e67cc77f309e6d0fde1f80ce651399672b5811a619f9a66da08dafcb1960bc7`, built from `9c7b3d4`.

### Added

- Tests that deploy the built wasm through the host's real deploy path, to
  prove the constructor requires the admin's authorization
  (`src/test_wasm.rs`). CI runs them after `stellar contract build`.
- **CI resource budget report.** Every public contract function's measured
  CPU instructions, memory, and ledger read/write footprint is checked
  against a threshold on every PR, and printed as a table in the job's
  Summary. See [docs/BUDGET.md](docs/BUDGET.md).
- **Error code reference.** `docs/ERRORS.md` documents every `Error`
  variant's code, meaning, and the test that triggers it. A CI check fails
  if a variant is added without a doc row, or if a doc row names a test
  that does not exist or does not actually assert that error. Notes that
  `AllocationCancelled`'s source comment is known to be inaccurate and will
  be corrected at the next planned redeploy.
- **Property-based tests for the safety invariant.** A `proptest`-driven
  test (`safety_invariant_holds_under_random_action_sequences`) runs long
  random sequences of `fund` / `register` / `claim` / `cancel` / `withdraw` /
  time advances and re-checks the core invariant, the allocation bookkeeping,
  and token conservation after every single step. See
  [docs/DESIGN.md §7](docs/DESIGN.md).

## 0.0.0

The first deployed version, configured with a separate `initialize` call.
Legacy: its testnet instance
`CB5HTYC4GZW67ET23SACDCWCCDQ3AKU4TYX7SAUQJSKS6LLQLYA4HG53` (wasm hash
`d34c4fc683959bcfe8a9cb41122e04ffd36cb04d6c3f08c385e35078c32ebcd0`) stays
deployed but is no longer supported.
