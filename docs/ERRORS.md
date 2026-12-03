# Error code reference

Every error the contract can return, defined in
[`src/error.rs`](../contracts/disbursement-vault/src/error.rs). Codes are
part of the public interface and are stable: existing variants are never
renumbered, only appended to (see [docs/DESIGN.md §5](DESIGN.md)).

A CI check (`every_error_variant_is_documented_and_tested` in
[`src/test.rs`](../contracts/disbursement-vault/src/test.rs)) fails if a
variant is added to `error.rs` without a row below, or if a row's listed
test does not exist or does not actually assert that error — so this table
cannot silently drift from the code. The one declared exception is
`AlreadyInitialized`, which is unreachable on a deployed vault and so has no
test; see its row.

| Code | Variant | Meaning | Raised when | Test |
|---|---|---|---|---|
| 1 | `AlreadyInitialized` | The vault was already configured. | **Never, on a deployed (v0.1.0+) vault.** This code is kept only so a legacy v0.0.0 vault's `initialize` can still report it; v0.1.0 replaced `initialize` with a `__constructor` that the host refuses to invoke twice (see [`constructor_cannot_be_invoked_again`](../contracts/disbursement-vault/src/test.rs), which exercises that refusal — but gets the host's generic error, not this code). | _none — unreachable on a deployed vault_ |
| 2 | `NotInitialized` | The vault has no configuration. | **Never on a deployed vault** either: `__constructor` always writes the config in the same transaction as the deploy. This check is purely defensive, reached only by removing the config entry by hand. | `every_function_reports_not_initialized_without_config` |
| 3 | `InvalidAmount` | An amount was zero or negative. | `fund`, `register`, or `withdraw` called with `amount <= 0`. | `fund_rejects_non_positive_amounts`, `register_rejects_non_positive_amounts`, `withdraw_rejects_non_positive_amounts` |
| 4 | `InvalidDeadline` | The constructor's `deadline` is not strictly after the current ledger time. | `__constructor` called with `deadline <= now`. The deployer never sees this code directly — the host reports a failed constructor as the generic `Error(Context, InvalidAction)`; code 4 appears only in the diagnostic event log. | `constructor_rejects_a_deadline_in_the_past_or_present` |
| 5 | `AllocationExists` | `register` was called for an address that already has an allocation. | Any `register(recipient, _)` where `recipient` already has an allocation, regardless of that allocation's status. | `register_rejects_a_duplicate_recipient` |
| 6 | `AllocationNotFound` | `claim` or `cancel` was called for an address with no allocation. | `claim(recipient)` or `cancel(recipient)` where `recipient` was never `register`ed. | `claim_without_an_allocation_is_rejected`, `cancel_without_an_allocation_is_rejected` |
| 7 | `AlreadyClaimed` | The allocation was already claimed. | A second `claim` on an already-`Claimed` allocation, or a `cancel` on one. | `claim_twice_is_rejected`, `cancel_of_a_claimed_allocation_is_rejected` |
| 8 | `AllocationCancelled` | The allocation was already cancelled. | A second `cancel` on an already-`Cancelled` allocation. **Note:** the doc comment on this variant in `error.rs` says it is returned when "`claim` was called on an allocation that the admin cancelled" — that comment is known to be inaccurate and will be corrected at the contract's next planned redeploy, since editing it now would change the deployed wasm hash (`0e67cc77...0bc7`). In the deployed code, `claim` cannot actually reach this arm: `claim` checks the deadline *before* it reads the allocation's status, and `cancel` is only possible once the deadline has passed, so by the time any allocation is `Cancelled`, `claim` has already returned `DeadlinePassed`. This is documented in [docs/DESIGN.md §7](DESIGN.md) and proved by `claim_after_cancel_is_rejected` below. The variant is in fact raised only by `cancel` after `cancel`. | `cancel_twice_is_rejected` |
| 9 | `InsufficientFunds` | The operation would exceed the funds actually available. | `register` where the new `total_allocated` would exceed the vault's token balance, or `withdraw` of more than the unencumbered balance (`balance - total_allocated`). | `register_cannot_exceed_the_vault_balance`, `withdraw_cannot_touch_a_pending_allocation`, `withdraw_on_an_empty_vault_is_rejected` |
| 10 | `DeadlineNotReached` | `cancel` was called before the deadline. | `cancel(recipient)` where `now < deadline`. | `cancel_before_the_deadline_is_rejected`, `the_deadline_boundary_belongs_to_cancel` |
| 11 | `DeadlinePassed` | `register` or `claim` was called at or after the deadline. | `register(_, _)` or `claim(_)` where `now >= deadline`. Also what `claim` returns for an allocation the admin has since cancelled, since `cancel` is only possible after the deadline — see the `AllocationCancelled` row above. | `register_is_rejected_at_and_after_the_deadline`, `claim_is_rejected_at_and_after_the_deadline`, `claim_after_cancel_is_rejected`, `the_deadline_boundary_belongs_to_cancel` |
| 12 | `MathOverflow` | A checked arithmetic operation over- or underflowed. | Any `checked_add` / `checked_sub` on a counter or amount returning `None` — in practice, allocations or claims totalling more than `i128::MAX`. | `counters_use_checked_math` |

## Re-deployment note

`AllocationCancelled`'s source comment (see code 8, above) is scheduled to
be corrected the next time the contract is redeployed with a wasm change
for other reasons. It is left as-is for now because editing `error.rs`
today — even only a doc comment — changes the compiled wasm, and the
currently deployed vault's wasm hash (`0e67cc77...0bc7`) must stay valid
until that redeploy.
