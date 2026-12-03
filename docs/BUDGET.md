# Resource budget report

Every CI run measures the Soroban host resources each public contract
function consumes and fails the job if any function exceeds its budget.
The measurement and the thresholds live in
[`src/test.rs`](../contracts/disbursement-vault/src/test.rs), in the
`resource_budget_report` test and the `THRESHOLDS` table above it.

## How it works

The test invokes every public function once, through a real `token`
Stellar Asset Contract, and reads back
[`Env::cost_estimate().resources()`](https://docs.rs/soroban-sdk/29/soroban_sdk/struct.Env.html#method.cost_estimate)
immediately after each call. That API returns what the Soroban host actually
metered for the invocation: CPU instructions, memory bytes, and the number
of ledger entries read and written — the same dimensions a transaction is
billed and bounded on, on a real network.

It runs as an ordinary test (`cargo test --all-features`, the step CI
already runs), so no extra CI job is needed. It:

1. prints a markdown table to stdout (`--nocapture` to see it locally), and
2. appends the same table to `$GITHUB_STEP_SUMMARY` when that variable is
   set, which is how it shows up on the **Summary** page of a GitHub Actions
   run, and
3. fails (`panic!`s, listing every function that is over budget) if any
   function's measured instructions, memory, read entries, or write entries
   exceed its threshold.

## How to read the report

Each row shows `measured / threshold` for every dimension:

| Function | Instructions | Memory (bytes) | Read entries | Write entries | Status |
|---|---:|---:|---:|---:|---|
| `claim` | 299779 / 550000 | 48259 / 90000 | 9 / 18 | 5 / 10 | OK |

`Read entries` is `disk_read_entries + memory_read_entries`: every ledger
entry the invocation touched for a read, whether it came from the in-memory
working set or had to be restored from disk. `Write entries` is ledger
entries modified.

A row with `Status: OVER BUDGET` means that function's cost grew past the
headroom its threshold was given — almost always because a change made the
function do more work (an extra storage read, a bigger loop, a new
sub-call). Treat it as a real regression signal, not noise: these numbers
only change when the contract's logic changes, since the test environment
and inputs are fixed.

## How to update a threshold on purpose

If a change to the contract *intentionally* makes a function more
expensive (for example, a new guard that reads an extra storage entry), its
threshold needs to move too, or every future PR will fail CI on a baseline
that is now wrong.

1. Run the report locally and read the new measured values:
   ```sh
   cargo test -p disbursement-vault --all-features resource_budget_report -- --nocapture
   ```
2. In `src/test.rs`, update that function's row in the `THRESHOLDS` constant.
   Keep roughly 2x headroom over the newly measured value, the same margin
   used when the table was first built — tight enough to catch a real
   regression, loose enough that normal SDK or host version drift does not
   make CI flaky.
3. Mention the new cost and why it increased in the PR description, so a
   reviewer can judge whether the extra cost is worth the feature.

The thresholds are a contract-authoring tool, not a network limit — Soroban
Mainnet's actual per-invocation limits (400M instructions, ~40MB memory, 200
read/write entries) are far above anything this contract approaches; see
`InvocationResourceLimits::mainnet()` in `soroban-sdk`'s `testutils`. Budget
thresholds here exist only to catch an unintended regression in this
contract's own design, not to approximate what the network would reject.
