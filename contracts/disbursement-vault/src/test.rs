#![cfg(test)]

extern crate std;

use soroban_sdk::{
    testutils::{
        storage::{Instance as _, Persistent as _},
        Address as _, AuthorizedFunction, Events as _, Ledger, MockAuth, MockAuthInvoke,
    },
    token::{StellarAssetClient, TokenClient},
    Address, Env, IntoVal, Symbol,
};

use crate::{
    Allocation, AllocationStatus, DisbursementVault, DisbursementVaultArgs,
    DisbursementVaultClient, Error,
};

const DAY: u64 = 86_400;
const START: u64 = 1_000_000;
/// Default deadline used by the fixtures: 30 days after `START`.
const DEADLINE: u64 = START + 30 * DAY;

/// A fully wired vault plus its backing SAC token.
struct Fixture<'a> {
    env: Env,
    vault: DisbursementVaultClient<'a>,
    vault_address: Address,
    token: TokenClient<'a>,
    sac: StellarAssetClient<'a>,
    admin: Address,
    alice: Address,
    bob: Address,
    /// A third recipient, used only by the property tests to widen the
    /// interleavings a random action sequence can produce.
    carol: Address,
}

impl<'a> Fixture<'a> {
    /// Registers a SAC and a vault constructed with `admin`, that SAC and
    /// `DEADLINE`, with the ledger clock at `START`.
    ///
    /// `env.register` approves the constructor's own `require_auth`, so the
    /// constructor's admin check is proved by the wasm deploy tests in
    /// `test_wasm.rs` instead. Every later call's auth is *not* mocked: each
    /// test opts in, so no test can pass by accident on auth it never
    /// exercised.
    fn new() -> Self {
        let env = Env::default();
        env.ledger().set_timestamp(START);

        let admin = Address::generate(&env);
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        let carol = Address::generate(&env);

        let sac = env.register_stellar_asset_contract_v2(admin.clone());
        let token_address = sac.address();

        let vault_address = env.register(
            DisbursementVault,
            DisbursementVaultArgs::__constructor(&admin, &token_address, &DEADLINE),
        );

        Self {
            vault: DisbursementVaultClient::new(&env, &vault_address),
            vault_address,
            token: TokenClient::new(&env, &token_address),
            sac: StellarAssetClient::new(&env, &token_address),
            env,
            admin,
            alice,
            bob,
            carol,
        }
    }

    /// Mints `amount` of the token to the admin, so the admin can fund.
    fn mint_to_admin(&self, amount: i128) {
        self.env.mock_all_auths();
        self.sac.mint(&self.admin, &amount);
    }

    /// Mint `amount` to the admin and fund the vault with it.
    fn fund_with(&self, amount: i128) {
        self.mint_to_admin(amount);
        self.env.mock_all_auths();
        self.vault.fund(&amount);
    }

    fn set_time(&self, timestamp: u64) {
        self.env.ledger().set_timestamp(timestamp);
    }

    /// Asserts the most recent invocation emitted exactly `expected` from the
    /// vault. Token events from the SAC sub-invocation are filtered out.
    fn assert_emitted<E: soroban_sdk::events::Event>(&self, expected: E) {
        let emitted = self
            .env
            .events()
            .all()
            .filter_by_contract(&self.vault_address);
        assert_eq!(
            emitted.events(),
            [expected.to_xdr(&self.env, &self.vault_address)].as_slice(),
        );
    }
}

// ---------------------------------------------------------------------------
// constructor
// ---------------------------------------------------------------------------

#[test]
fn constructor_sets_config_and_zeroes_counters() {
    let f = Fixture::new();

    assert_eq!(f.vault.get_admin(), f.admin);
    assert_eq!(f.vault.get_token(), f.token.address);
    assert_eq!(f.vault.get_deadline(), DEADLINE);
    assert_eq!(f.vault.total_allocated(), 0);
    assert_eq!(f.vault.total_claimed(), 0);
    assert_eq!(f.vault.available(), 0);
}

/// Constructs a vault with `deadline` and returns the panic message, or `None`
/// if construction succeeded.
fn construction_failure(deadline: u64) -> Option<std::string::String> {
    let env = Env::default();
    env.ledger().set_timestamp(START);
    let admin = Address::generate(&env);
    let token = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        env.register(
            DisbursementVault,
            DisbursementVaultArgs::__constructor(&admin, &token, &deadline),
        );
    }))
    .err()
    .map(|e| match e.downcast::<std::string::String>() {
        Ok(msg) => *msg,
        Err(e) => std::string::String::from(*e.downcast::<&str>().unwrap()),
    })
}

/// The deadline must be strictly in the future. The host reports a failed
/// constructor to the deployer as the generic `Error(Context, InvalidAction)`;
/// the vault's own `InvalidDeadline` (#4) appears only in the diagnostic log,
/// which is where this asserts it.
#[test]
fn constructor_rejects_a_deadline_in_the_past_or_present() {
    // The bound is exclusive: a deadline exactly at `now` is also invalid.
    for deadline in [START - 1, START] {
        let msg = construction_failure(deadline)
            .unwrap_or_else(|| panic!("deadline {deadline} must be rejected"));
        assert!(
            msg.contains("HostError: Error(Context, InvalidAction)"),
            "deployer-facing error should be generic: {msg}"
        );
        assert!(
            msg.contains("\"constructor invocation has failed with error\", Error(Contract, #4)"),
            "the underlying error should be InvalidDeadline (#4): {msg}"
        );
    }
    assert_eq!(construction_failure(START + 1), None);
}

/// The host refuses to invoke a `__`-prefixed function directly, so the
/// constructor cannot be re-run to replace the admin, token or deadline.
#[test]
fn constructor_cannot_be_invoked_again() {
    let f = Fixture::new();

    f.env.mock_all_auths();
    let result = f.env.try_invoke_contract::<(), soroban_sdk::Error>(
        &f.vault_address,
        &Symbol::new(&f.env, "__constructor"),
        (f.alice.clone(), f.token.address.clone(), DEADLINE + 1).into_val(&f.env),
    );
    // The host's "can't invoke a reserved function directly" error.
    assert_eq!(
        result,
        Err(Ok(soroban_sdk::Error::from_type_and_code(
            soroban_sdk::xdr::ScErrorType::Context,
            soroban_sdk::xdr::ScErrorCode::InvalidAction,
        ))),
    );

    assert_eq!(f.vault.get_admin(), f.admin);
    assert_eq!(f.vault.get_deadline(), DEADLINE);
}

/// Defensive path: a deployed vault always has a config, because the
/// constructor writes it. If it were ever missing, every function must fail
/// with the typed `NotInitialized` rather than trap. The config is removed by
/// hand to reach this state.
#[test]
fn every_function_reports_not_initialized_without_config() {
    let f = Fixture::new();
    f.env.as_contract(&f.vault_address, || {
        f.env.storage().instance().remove(&crate::DataKey::Config)
    });
    f.env.mock_all_auths();

    assert_eq!(
        f.vault.try_fund(&100).unwrap_err().unwrap(),
        Error::NotInitialized
    );
    assert_eq!(
        f.vault.try_register(&f.alice, &100).unwrap_err().unwrap(),
        Error::NotInitialized
    );
    assert_eq!(
        f.vault.try_claim(&f.alice).unwrap_err().unwrap(),
        Error::NotInitialized
    );
    assert_eq!(
        f.vault.try_cancel(&f.alice).unwrap_err().unwrap(),
        Error::NotInitialized
    );
    assert_eq!(
        f.vault.try_withdraw(&f.admin, &100).unwrap_err().unwrap(),
        Error::NotInitialized
    );
    assert_eq!(
        f.vault.try_get_admin().unwrap_err().unwrap(),
        Error::NotInitialized
    );
    assert_eq!(
        f.vault.try_get_token().unwrap_err().unwrap(),
        Error::NotInitialized
    );
    assert_eq!(
        f.vault.try_get_deadline().unwrap_err().unwrap(),
        Error::NotInitialized
    );
    assert_eq!(
        f.vault.try_available().unwrap_err().unwrap(),
        Error::NotInitialized
    );
}

// ---------------------------------------------------------------------------
// fund
// ---------------------------------------------------------------------------

#[test]
fn fund_moves_tokens_into_the_vault() {
    let f = Fixture::new();
    f.mint_to_admin(1_000);

    f.env.mock_all_auths();
    f.vault.fund(&400);

    assert_eq!(f.token.balance(&f.vault_address), 400);
    assert_eq!(f.token.balance(&f.admin), 600);
    assert_eq!(f.vault.available(), 400);
}

#[test]
fn fund_is_cumulative() {
    let f = Fixture::new();
    f.mint_to_admin(1_000);

    f.env.mock_all_auths();
    f.vault.fund(&100);
    f.env.mock_all_auths();
    f.vault.fund(&250);

    assert_eq!(f.token.balance(&f.vault_address), 350);
}

#[test]
fn fund_rejects_non_positive_amounts() {
    let f = Fixture::new();
    f.mint_to_admin(1_000);

    for bad in [0_i128, -1, -1_000] {
        f.env.mock_all_auths();
        assert_eq!(
            f.vault.try_fund(&bad).unwrap_err().unwrap(),
            Error::InvalidAmount,
            "fund({bad}) must be rejected",
        );
    }
    assert_eq!(f.token.balance(&f.vault_address), 0);
}

/// Funding after the deadline is allowed: the tokens are unencumbered and the
/// admin can withdraw them again.
#[test]
fn fund_is_allowed_after_the_deadline() {
    let f = Fixture::new();
    f.mint_to_admin(1_000);
    f.set_time(DEADLINE + 1);

    f.env.mock_all_auths();
    f.vault.fund(&100);

    assert_eq!(f.token.balance(&f.vault_address), 100);
}

// ---------------------------------------------------------------------------
// register
// ---------------------------------------------------------------------------

#[test]
fn register_earmarks_funds() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    assert_eq!(
        f.vault.get_allocation(&f.alice),
        Some(Allocation {
            amount: 300,
            status: AllocationStatus::Pending,
        })
    );
    assert_eq!(f.vault.total_allocated(), 300);
    assert_eq!(f.vault.available(), 700);
    // Registering moves no tokens.
    assert_eq!(f.token.balance(&f.vault_address), 1_000);
}

#[test]
fn register_accumulates_across_recipients() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);
    f.env.mock_all_auths();
    f.vault.register(&f.bob, &700);

    assert_eq!(f.vault.total_allocated(), 1_000);
    assert_eq!(f.vault.available(), 0);
}

#[test]
fn register_rejects_a_duplicate_recipient() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_register(&f.alice, &50).unwrap_err().unwrap(),
        Error::AllocationExists,
    );
    // The original allocation is untouched.
    assert_eq!(f.vault.get_allocation(&f.alice).unwrap().amount, 300);
    assert_eq!(f.vault.total_allocated(), 300);
}

#[test]
fn register_rejects_non_positive_amounts() {
    let f = Fixture::new();
    f.fund_with(1_000);

    for bad in [0_i128, -1] {
        f.env.mock_all_auths();
        assert_eq!(
            f.vault.try_register(&f.alice, &bad).unwrap_err().unwrap(),
            Error::InvalidAmount,
        );
    }
}

/// The core backing check: an allocation may never exceed what the vault holds.
#[test]
fn register_cannot_exceed_the_vault_balance() {
    let f = Fixture::new();
    f.fund_with(500);

    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_register(&f.alice, &501).unwrap_err().unwrap(),
        Error::InsufficientFunds,
    );

    // Exactly the balance is fine.
    f.env.mock_all_auths();
    f.vault.register(&f.alice, &500);

    // But now nothing is left to earmark.
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_register(&f.bob, &1).unwrap_err().unwrap(),
        Error::InsufficientFunds,
    );
}

#[test]
fn register_is_rejected_at_and_after_the_deadline() {
    let f = Fixture::new();
    f.fund_with(1_000);

    // Inclusive: exactly at the deadline is already too late.
    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_register(&f.alice, &100).unwrap_err().unwrap(),
        Error::DeadlinePassed,
    );

    f.set_time(DEADLINE + DAY);
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_register(&f.alice, &100).unwrap_err().unwrap(),
        Error::DeadlinePassed,
    );
}

// ---------------------------------------------------------------------------
// claim
// ---------------------------------------------------------------------------

#[test]
fn claim_pays_the_recipient() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    f.env.mock_all_auths();
    f.vault.claim(&f.alice);

    assert_eq!(f.token.balance(&f.alice), 300);
    assert_eq!(f.token.balance(&f.vault_address), 700);
    assert_eq!(
        f.vault.get_allocation(&f.alice).unwrap().status,
        AllocationStatus::Claimed
    );
    assert_eq!(f.vault.total_allocated(), 0);
    assert_eq!(f.vault.total_claimed(), 300);
    assert_eq!(f.vault.available(), 700);
}

/// The required double-claim case: the second attempt must be a typed error and
/// must not move any tokens.
#[test]
fn claim_twice_is_rejected() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);
    f.env.mock_all_auths();
    f.vault.claim(&f.alice);

    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_claim(&f.alice).unwrap_err().unwrap(),
        Error::AlreadyClaimed,
    );

    assert_eq!(f.token.balance(&f.alice), 300, "no second payout");
    assert_eq!(f.vault.total_claimed(), 300);
}

#[test]
fn claim_without_an_allocation_is_rejected() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_claim(&f.bob).unwrap_err().unwrap(),
        Error::AllocationNotFound,
    );
}

#[test]
fn claim_is_rejected_at_and_after_the_deadline() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    // Exclusive bound: exactly at the deadline, claiming is already closed.
    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_claim(&f.alice).unwrap_err().unwrap(),
        Error::DeadlinePassed,
    );
    assert_eq!(f.token.balance(&f.alice), 0);

    // One second before, it still works.
    f.set_time(DEADLINE - 1);
    f.env.mock_all_auths();
    f.vault.claim(&f.alice);
    assert_eq!(f.token.balance(&f.alice), 300);
}

/// The required claim-after-cancel case.
#[test]
fn claim_after_cancel_is_rejected() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    f.vault.cancel(&f.alice);

    // Past the deadline, claim hits the deadline guard first.
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_claim(&f.alice).unwrap_err().unwrap(),
        Error::DeadlinePassed,
    );

    assert_eq!(
        f.token.balance(&f.alice),
        0,
        "a cancelled allocation never pays"
    );
}

/// After `cancel`, the getter reports the allocation as `Cancelled` with its
/// amount unchanged.
///
/// This does not exercise `claim`'s `AllocationCancelled` arm. That arm cannot
/// be reached: `cancel` needs the deadline to have passed, and `claim` rejects
/// any call at or after the deadline before it reads the status (see
/// `claim_after_cancel_is_rejected` and the "Defensive code" section of
/// `docs/THREAT_MODEL.md`).
#[test]
fn cancelled_status_is_reported_by_the_getter() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    f.vault.cancel(&f.alice);

    assert_eq!(
        f.vault.get_allocation(&f.alice),
        Some(Allocation {
            amount: 300,
            status: AllocationStatus::Cancelled,
        })
    );
}

// ---------------------------------------------------------------------------
// cancel
// ---------------------------------------------------------------------------

#[test]
fn cancel_releases_the_encumbrance_without_moving_tokens() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);
    assert_eq!(f.vault.available(), 700);

    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    f.vault.cancel(&f.alice);

    assert_eq!(f.vault.total_allocated(), 0);
    assert_eq!(f.vault.available(), 1_000, "funds are reclaimable again");
    assert_eq!(
        f.token.balance(&f.vault_address),
        1_000,
        "cancel moves nothing"
    );
    assert_eq!(f.token.balance(&f.alice), 0);
}

#[test]
fn cancel_before_the_deadline_is_rejected() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_cancel(&f.alice).unwrap_err().unwrap(),
        Error::DeadlineNotReached,
    );

    // One second before the deadline is still too early.
    f.set_time(DEADLINE - 1);
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_cancel(&f.alice).unwrap_err().unwrap(),
        Error::DeadlineNotReached,
    );
    assert_eq!(f.vault.total_allocated(), 300);
}

/// At exactly `deadline`, cancel is valid and claim is not: the boundary
/// resolves to exactly one of the two, so they can never race.
#[test]
fn the_deadline_boundary_belongs_to_cancel() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    f.set_time(DEADLINE);

    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_claim(&f.alice).unwrap_err().unwrap(),
        Error::DeadlinePassed,
    );

    f.env.mock_all_auths();
    f.vault.cancel(&f.alice);
    assert_eq!(f.vault.total_allocated(), 0);
}

#[test]
fn cancel_without_an_allocation_is_rejected() {
    let f = Fixture::new();
    f.fund_with(1_000);
    f.set_time(DEADLINE);

    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_cancel(&f.bob).unwrap_err().unwrap(),
        Error::AllocationNotFound,
    );
}

#[test]
fn cancel_twice_is_rejected() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    f.vault.cancel(&f.alice);

    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_cancel(&f.alice).unwrap_err().unwrap(),
        Error::AllocationCancelled,
    );
    assert_eq!(f.vault.total_allocated(), 0, "no double release");
}

#[test]
fn cancel_of_a_claimed_allocation_is_rejected() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);
    f.env.mock_all_auths();
    f.vault.claim(&f.alice);

    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_cancel(&f.alice).unwrap_err().unwrap(),
        Error::AlreadyClaimed,
    );
    // Releasing it again would corrupt the encumbrance.
    assert_eq!(f.vault.total_allocated(), 0);
}

// ---------------------------------------------------------------------------
// withdraw — the central safety property
// ---------------------------------------------------------------------------

#[test]
fn withdraw_sends_unencumbered_funds() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.withdraw(&f.bob, &400);

    assert_eq!(f.token.balance(&f.bob), 400);
    assert_eq!(f.token.balance(&f.vault_address), 600);
}

/// The most important test in the suite: a pending allocation's funds are
/// untouchable by the admin.
#[test]
fn withdraw_cannot_touch_a_pending_allocation() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &700);
    assert_eq!(f.vault.available(), 300);

    // The full balance is not withdrawable...
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_withdraw(&f.admin, &1_000).unwrap_err().unwrap(),
        Error::InsufficientFunds,
    );
    // ...nor even one unit beyond the unencumbered part.
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_withdraw(&f.admin, &301).unwrap_err().unwrap(),
        Error::InsufficientFunds,
    );

    // Exactly the unencumbered part succeeds.
    f.env.mock_all_auths();
    f.vault.withdraw(&f.admin, &300);
    assert_eq!(f.token.balance(&f.vault_address), 700);

    // And Alice can still be paid in full.
    f.env.mock_all_auths();
    f.vault.claim(&f.alice);
    assert_eq!(f.token.balance(&f.alice), 700);
    assert_eq!(f.token.balance(&f.vault_address), 0);
}

#[test]
fn withdraw_rejects_non_positive_amounts() {
    let f = Fixture::new();
    f.fund_with(1_000);

    for bad in [0_i128, -5] {
        f.env.mock_all_auths();
        assert_eq!(
            f.vault.try_withdraw(&f.admin, &bad).unwrap_err().unwrap(),
            Error::InvalidAmount,
        );
    }
}

#[test]
fn withdraw_on_an_empty_vault_is_rejected() {
    let f = Fixture::new();

    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_withdraw(&f.admin, &1).unwrap_err().unwrap(),
        Error::InsufficientFunds,
    );
}

/// cancel + withdraw together are the "reclaim" path from the brief.
#[test]
fn cancel_then_withdraw_reclaims_everything() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &600);
    f.env.mock_all_auths();
    f.vault.register(&f.bob, &400);
    assert_eq!(f.vault.available(), 0);

    f.set_time(DEADLINE + DAY);
    f.env.mock_all_auths();
    f.vault.cancel(&f.alice);
    f.env.mock_all_auths();
    f.vault.cancel(&f.bob);

    assert_eq!(f.vault.available(), 1_000);

    f.env.mock_all_auths();
    f.vault.withdraw(&f.admin, &1_000);

    assert_eq!(f.token.balance(&f.vault_address), 0);
    assert_eq!(f.token.balance(&f.admin), 1_000);
    assert_eq!(f.vault.total_allocated(), 0);
    assert_eq!(f.vault.total_claimed(), 0);
}

// ---------------------------------------------------------------------------
// authorization
// ---------------------------------------------------------------------------

/// Each admin-only function must fail with no auth mocked. `mock_all_auths` is
/// deliberately avoided so these assertions mean something.
#[test]
fn admin_functions_require_auth() {
    let f = Fixture::new();
    f.fund_with(1_000);

    // Registered up front so that every call below would *succeed* if auth were
    // the only thing missing. Otherwise these assertions could pass for an
    // unrelated reason and would survive the removal of `require_auth`.
    f.env.mock_all_auths();
    f.vault.register(&f.alice, &100);

    f.env.set_auths(&[]);
    assert!(f.vault.try_fund(&10).is_err(), "fund must require auth");

    f.env.set_auths(&[]);
    assert!(
        f.vault.try_register(&f.bob, &10).is_err(),
        "register must require auth"
    );

    f.env.set_auths(&[]);
    assert!(
        f.vault.try_withdraw(&f.admin, &10).is_err(),
        "withdraw must require auth"
    );

    f.set_time(DEADLINE);
    f.env.set_auths(&[]);
    assert!(
        f.vault.try_cancel(&f.alice).is_err(),
        "cancel must require auth"
    );

    // Nothing moved and nothing settled.
    assert_eq!(f.token.balance(&f.vault_address), 1_000);
    assert_eq!(f.vault.total_allocated(), 100);
    assert_eq!(f.vault.get_allocation(&f.bob), None);
}

/// A non-admin must not be able to drive admin-only functions, even with their
/// own signature present.
#[test]
fn non_admin_cannot_call_admin_functions() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_auths(&[MockAuth {
        address: &f.alice,
        invoke: &MockAuthInvoke {
            contract: &f.vault_address,
            fn_name: "withdraw",
            args: (f.alice.clone(), 100_i128).into_val(&f.env),
            sub_invokes: &[],
        },
    }]);
    assert!(
        f.vault.try_withdraw(&f.alice, &100).is_err(),
        "alice's signature must not authorize a withdraw"
    );
    assert_eq!(f.token.balance(&f.alice), 0);
}

/// `claim` must be authorized by the recipient themselves.
#[test]
fn claim_requires_the_recipients_own_auth() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    // No auth at all.
    f.env.set_auths(&[]);
    assert!(f.vault.try_claim(&f.alice).is_err(), "claim needs auth");

    // Bob's signature must not let Bob drain Alice's allocation.
    f.env.mock_auths(&[MockAuth {
        address: &f.bob,
        invoke: &MockAuthInvoke {
            contract: &f.vault_address,
            fn_name: "claim",
            args: (f.alice.clone(),).into_val(&f.env),
            sub_invokes: &[],
        },
    }]);
    assert!(
        f.vault.try_claim(&f.alice).is_err(),
        "bob must not be able to claim for alice"
    );

    assert_eq!(f.token.balance(&f.alice), 0);
    assert_eq!(f.token.balance(&f.bob), 0);
    assert_eq!(f.vault.total_allocated(), 300, "nothing settled");
}

/// Structural check that `claim` really required *alice*, not merely "some" auth.
#[test]
fn claim_records_the_recipient_as_the_authorizer() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    f.env.mock_all_auths();
    f.vault.claim(&f.alice);

    let auths = f.env.auths();
    let claim_auth = auths
        .iter()
        .find(|(address, invocation)| {
            *address == f.alice
                && matches!(
                    &invocation.function,
                    AuthorizedFunction::Contract((contract, fn_name, _))
                        if *contract == f.vault_address
                            && *fn_name == Symbol::new(&f.env, "claim")
                )
        })
        .cloned();

    assert!(
        claim_auth.is_some(),
        "expected alice to be recorded as claim's authorizer, got {auths:?}"
    );
}

/// Structural check that `register` required the admin specifically.
#[test]
fn register_records_the_admin_as_the_authorizer() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    let auths = f.env.auths();
    let found = auths.iter().any(|(address, invocation)| {
        *address == f.admin
            && matches!(
                &invocation.function,
                AuthorizedFunction::Contract((contract, fn_name, _))
                    if *contract == f.vault_address
                        && *fn_name == Symbol::new(&f.env, "register")
            )
    });

    assert!(found, "expected admin to authorize register, got {auths:?}");
}

// ---------------------------------------------------------------------------
// events
// ---------------------------------------------------------------------------

/// Walks the whole lifecycle, asserting the exact event payload after each
/// operation. `events().all()` only reports the most recent invocation, so each
/// assertion is made immediately after its call.
#[test]
fn every_operation_emits_its_event() {
    // The constructor runs inside `Fixture::new`'s `register`, so that is the
    // most recent invocation here.
    let f = Fixture::new();
    f.assert_emitted(crate::events::Initialized {
        admin: f.admin.clone(),
        token: f.token.address.clone(),
        deadline: DEADLINE,
    });
    f.mint_to_admin(1_000);

    f.env.mock_all_auths();
    f.vault.fund(&1_000);
    f.assert_emitted(crate::events::Funded {
        from: f.admin.clone(),
        amount: 1_000,
        balance: 1_000,
    });

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);
    f.assert_emitted(crate::events::Registered {
        recipient: f.alice.clone(),
        amount: 300,
        total_allocated: 300,
    });

    f.env.mock_all_auths();
    f.vault.claim(&f.alice);
    f.assert_emitted(crate::events::Claimed {
        recipient: f.alice.clone(),
        amount: 300,
    });

    f.env.mock_all_auths();
    f.vault.register(&f.bob, &200);
    f.assert_emitted(crate::events::Registered {
        recipient: f.bob.clone(),
        amount: 200,
        total_allocated: 200,
    });

    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    f.vault.cancel(&f.bob);
    f.assert_emitted(crate::events::Cancelled {
        recipient: f.bob.clone(),
        amount: 200,
    });

    f.env.mock_all_auths();
    f.vault.withdraw(&f.admin, &700);
    f.assert_emitted(crate::events::Withdrawn {
        to: f.admin.clone(),
        amount: 700,
    });
}

/// A failed call must emit nothing.
#[test]
fn a_rejected_call_emits_no_event() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    assert!(f.vault.try_register(&f.alice, &0).is_err());

    let emitted = f.env.events().all().filter_by_contract(&f.vault_address);
    assert!(
        emitted.events().is_empty(),
        "a rejected register must not emit: {emitted:?}"
    );
}

// ---------------------------------------------------------------------------
// TTL / archival
// ---------------------------------------------------------------------------

/// An allocation can still be read and claimed after 45 days of ledgers.
///
/// This does not prove that `register` extends the allocation's TTL: the test
/// still passes with `extend_allocation` or `extend_instance` removed, as a
/// cargo-mutants run showed (#11). The bump is covered by the exact-TTL tests
/// below: `state_changing_calls_extend_the_instance_ttl`,
/// `register_claim_and_cancel_extend_the_allocation_ttl` and
/// `extension_applies_at_the_30_day_threshold_and_not_above`.
#[test]
fn allocations_survive_well_past_the_default_ttl() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    // Advance 45 days of ledgers: past the 30-day threshold, but inside the
    // 60-day extension.
    let ledgers = 45 * crate::storage::DAY_IN_LEDGERS;
    f.env.ledger().with_mut(|li| {
        li.sequence_number += ledgers;
        li.timestamp = DEADLINE - 1;
    });

    assert_eq!(
        f.vault.get_allocation(&f.alice),
        Some(Allocation {
            amount: 300,
            status: AllocationStatus::Pending,
        }),
        "allocation should not have been archived"
    );

    f.env.mock_all_auths();
    f.vault.claim(&f.alice);
    assert_eq!(f.token.balance(&f.alice), 300);
}

/// Reading an allocation must not extend its TTL — extension is a ledger write
/// and getters are meant to be pure.
#[test]
fn getters_do_not_extend_ttl() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);

    let key = crate::DataKey::Allocation(f.alice.clone());
    let ttl_before = f.env.as_contract(&f.vault_address, || {
        f.env.storage().persistent().get_ttl(&key)
    });

    let _ = f.vault.get_allocation(&f.alice);
    let _ = f.vault.total_allocated();

    let ttl_after = f.env.as_contract(&f.vault_address, || {
        f.env.storage().persistent().get_ttl(&key)
    });

    assert_eq!(ttl_before, ttl_after, "a read must not bump TTL");
}

impl Fixture<'_> {
    fn instance_ttl(&self) -> u32 {
        self.env.as_contract(&self.vault_address, || {
            self.env.storage().instance().get_ttl()
        })
    }

    fn allocation_ttl(&self, recipient: &Address) -> u32 {
        let key = crate::DataKey::Allocation(recipient.clone());
        self.env.as_contract(&self.vault_address, || {
            self.env.storage().persistent().get_ttl(&key)
        })
    }

    /// Advances the ledger sequence only; the timestamp, which the deadline
    /// checks use, is left alone.
    fn advance_ledgers(&self, ledgers: u32) {
        self.env
            .ledger()
            .with_mut(|li| li.sequence_number += ledgers);
    }
}

/// 40 days: enough to take a freshly extended (60-day) entry below the 30-day
/// threshold, but leaving it well above one day of TTL, so a threshold that
/// was accidentally shrunk (e.g. `30 + DAY_IN_LEDGERS`) would not bump it.
const AGE_PAST_THRESHOLD: u32 = 40 * crate::storage::DAY_IN_LEDGERS;

/// Every state-changing function must extend the instance to the full 60 days
/// once its TTL has dropped below the 30-day threshold. Exact values, so this
/// fails if the extension is removed or either constant changes.
#[test]
fn state_changing_calls_extend_the_instance_ttl() {
    use crate::storage::INSTANCE_EXTEND;

    let f = Fixture::new();
    f.mint_to_admin(1_000);
    assert_eq!(f.instance_ttl(), INSTANCE_EXTEND, "constructor");

    f.advance_ledgers(AGE_PAST_THRESHOLD);
    f.env.mock_all_auths();
    f.vault.fund(&1_000);
    assert_eq!(f.instance_ttl(), INSTANCE_EXTEND, "fund");

    f.advance_ledgers(AGE_PAST_THRESHOLD);
    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);
    assert_eq!(f.instance_ttl(), INSTANCE_EXTEND, "register");

    f.env.mock_all_auths();
    f.vault.register(&f.bob, &200);

    f.advance_ledgers(AGE_PAST_THRESHOLD);
    f.env.mock_all_auths();
    f.vault.claim(&f.alice);
    assert_eq!(f.instance_ttl(), INSTANCE_EXTEND, "claim");

    f.advance_ledgers(AGE_PAST_THRESHOLD);
    f.env.mock_all_auths();
    f.vault.withdraw(&f.admin, &100);
    assert_eq!(f.instance_ttl(), INSTANCE_EXTEND, "withdraw");

    f.set_time(DEADLINE);
    f.advance_ledgers(AGE_PAST_THRESHOLD);
    f.env.mock_all_auths();
    f.vault.cancel(&f.bob);
    assert_eq!(f.instance_ttl(), INSTANCE_EXTEND, "cancel");
}

/// Every function that writes an allocation must extend it to the full 60
/// days once its TTL has dropped below the 30-day threshold.
#[test]
fn register_claim_and_cancel_extend_the_allocation_ttl() {
    use crate::storage::ALLOCATION_EXTEND;

    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);
    f.env.mock_all_auths();
    f.vault.register(&f.bob, &200);
    assert_eq!(f.allocation_ttl(&f.alice), ALLOCATION_EXTEND, "register");

    f.advance_ledgers(AGE_PAST_THRESHOLD);
    f.env.mock_all_auths();
    f.vault.claim(&f.alice);
    assert_eq!(f.allocation_ttl(&f.alice), ALLOCATION_EXTEND, "claim");

    f.set_time(DEADLINE);
    // Bob's entry aged with Alice's, so it too is below the threshold.
    f.env.mock_all_auths();
    f.vault.cancel(&f.bob);
    assert_eq!(f.allocation_ttl(&f.bob), ALLOCATION_EXTEND, "cancel");
}

/// The bump applies at exactly 30 days of TTL left and not one ledger above,
/// matching the host's `ttl <= threshold` rule. Pins both thresholds from
/// both sides, so a call made while the entry is still healthy stays cheap.
#[test]
fn extension_applies_at_the_30_day_threshold_and_not_above() {
    use crate::storage::{
        ALLOCATION_EXTEND, ALLOCATION_THRESHOLD, INSTANCE_EXTEND, INSTANCE_THRESHOLD,
    };

    let f = Fixture::new();
    f.mint_to_admin(1_000);
    f.env.mock_all_auths();
    f.vault.fund(&500);
    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);
    f.env.mock_all_auths();
    f.vault.register(&f.bob, &200);

    // One ledger above the threshold: nothing is bumped.
    assert_eq!(f.instance_ttl(), INSTANCE_EXTEND);
    f.advance_ledgers(f.instance_ttl() - INSTANCE_THRESHOLD - 1);
    assert_eq!(f.instance_ttl(), INSTANCE_THRESHOLD + 1);
    assert_eq!(f.allocation_ttl(&f.alice), ALLOCATION_THRESHOLD + 1);
    f.env.mock_all_auths();
    f.vault.claim(&f.alice);
    assert_eq!(f.instance_ttl(), INSTANCE_THRESHOLD + 1, "instance above");
    assert_eq!(
        f.allocation_ttl(&f.alice),
        ALLOCATION_THRESHOLD + 1,
        "allocation above"
    );

    // Exactly at the threshold: both are bumped back to 60 days.
    f.advance_ledgers(1);
    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    f.vault.cancel(&f.bob);
    assert_eq!(f.instance_ttl(), INSTANCE_EXTEND, "instance at");
    assert_eq!(f.allocation_ttl(&f.bob), ALLOCATION_EXTEND, "allocation at");
}

// ---------------------------------------------------------------------------
// integration-flavoured: multiple recipients, partial claims
// ---------------------------------------------------------------------------

#[test]
fn partial_claims_then_cancel_the_remainder() {
    let f = Fixture::new();
    f.fund_with(1_000);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &400);
    f.env.mock_all_auths();
    f.vault.register(&f.bob, &600);

    // Alice claims; Bob never does.
    f.env.mock_all_auths();
    f.vault.claim(&f.alice);

    assert_eq!(f.vault.total_allocated(), 600);
    assert_eq!(f.vault.total_claimed(), 400);
    assert_eq!(f.vault.available(), 0);

    // After the deadline the admin reclaims Bob's share.
    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    f.vault.cancel(&f.bob);
    assert_eq!(f.vault.available(), 600);

    f.env.mock_all_auths();
    f.vault.withdraw(&f.admin, &600);

    assert_eq!(f.token.balance(&f.alice), 400);
    assert_eq!(f.token.balance(&f.bob), 0);
    assert_eq!(f.token.balance(&f.admin), 600);
    assert_eq!(f.token.balance(&f.vault_address), 0);
}

/// The invariant `total_allocated <= balance` must hold after every operation
/// in a longer mixed sequence.
#[test]
fn the_backing_invariant_holds_throughout() {
    let f = Fixture::new();
    f.fund_with(1_000);

    let assert_invariant = || {
        let balance = f.token.balance(&f.vault_address);
        let allocated = f.vault.total_allocated();
        assert!(
            allocated <= balance,
            "invariant violated: allocated {allocated} > balance {balance}"
        );
    };

    assert_invariant();

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &400);
    assert_invariant();

    f.env.mock_all_auths();
    f.vault.register(&f.bob, &500);
    assert_invariant();

    f.env.mock_all_auths();
    f.vault.claim(&f.alice);
    assert_invariant();

    f.env.mock_all_auths();
    f.vault.withdraw(&f.admin, &100);
    assert_invariant();

    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    f.vault.cancel(&f.bob);
    assert_invariant();

    f.env.mock_all_auths();
    f.vault.withdraw(&f.admin, &500);
    assert_invariant();

    assert_eq!(f.token.balance(&f.vault_address), 0);
}

/// Large amounts near `i128::MAX` must produce a typed `MathOverflow` rather
/// than trapping, proving the checked-math paths are reachable.
#[test]
fn counters_use_checked_math() {
    let f = Fixture::new();
    f.mint_to_admin(i128::MAX);

    f.env.mock_all_auths();
    f.vault.fund(&i128::MAX);

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &i128::MAX);
    assert_eq!(f.vault.total_allocated(), i128::MAX);

    // A second allocation of any size would overflow `total_allocated`.
    // `register` adds before it compares against the balance, so the error is
    // exactly `MathOverflow`, not `InsufficientFunds`.
    f.env.mock_all_auths();
    assert_eq!(
        f.vault.try_register(&f.bob, &1).unwrap_err().unwrap(),
        Error::MathOverflow,
    );

    // And the vault is still consistent.
    assert_eq!(f.vault.total_allocated(), i128::MAX);
}

// ---------------------------------------------------------------------------
// resource budget report (issue #9)
// ---------------------------------------------------------------------------
//
// Measures, for every public contract function, the resources the Soroban
// host metered during its invocation (`Env::cost_estimate().resources()`),
// prints a table, and fails listing every function that is over budget. See
// docs/BUDGET.md for how to read the report and how to raise a threshold on
// purpose.

/// One function's measured resources, or its threshold — both share this
/// shape so a row can be checked against its limit field by field.
struct Budget {
    name: &'static str,
    instructions: i64,
    mem_bytes: i64,
    /// `disk_read_entries + memory_read_entries`: every ledger entry the
    /// invocation read, in memory or restored from disk.
    read_entries: u32,
    write_entries: u32,
}

/// Per-function thresholds, with roughly 2x headroom over the cost measured
/// on 2026-12-03 against soroban-sdk 29.0.1 (see docs/BUDGET.md for the
/// measured baseline and how to update a threshold on purpose).
const THRESHOLDS: &[Budget] = &[
    Budget {
        name: "__constructor",
        instructions: 150_000,
        mem_bytes: 25_000,
        read_entries: 10,
        write_entries: 6,
    },
    Budget {
        name: "fund",
        instructions: 500_000,
        mem_bytes: 80_000,
        read_entries: 16,
        write_entries: 6,
    },
    Budget {
        name: "register",
        instructions: 350_000,
        mem_bytes: 60_000,
        read_entries: 16,
        write_entries: 6,
    },
    Budget {
        name: "claim",
        instructions: 550_000,
        mem_bytes: 90_000,
        read_entries: 18,
        write_entries: 10,
    },
    Budget {
        name: "cancel",
        instructions: 250_000,
        mem_bytes: 45_000,
        read_entries: 14,
        write_entries: 6,
    },
    Budget {
        name: "withdraw",
        instructions: 500_000,
        mem_bytes: 90_000,
        read_entries: 16,
        write_entries: 6,
    },
    Budget {
        name: "get_admin",
        instructions: 60_000,
        mem_bytes: 12_000,
        read_entries: 4,
        write_entries: 1,
    },
    Budget {
        name: "get_token",
        instructions: 60_000,
        mem_bytes: 12_000,
        read_entries: 4,
        write_entries: 1,
    },
    Budget {
        name: "get_deadline",
        instructions: 60_000,
        mem_bytes: 12_000,
        read_entries: 4,
        write_entries: 1,
    },
    Budget {
        name: "get_allocation",
        instructions: 70_000,
        mem_bytes: 14_000,
        read_entries: 6,
        write_entries: 1,
    },
    Budget {
        name: "total_allocated",
        instructions: 60_000,
        mem_bytes: 12_000,
        read_entries: 4,
        write_entries: 1,
    },
    Budget {
        name: "total_claimed",
        instructions: 60_000,
        mem_bytes: 12_000,
        read_entries: 4,
        write_entries: 1,
    },
    Budget {
        name: "available",
        instructions: 150_000,
        mem_bytes: 30_000,
        read_entries: 8,
        write_entries: 1,
    },
];

fn threshold_for(name: &str) -> &'static Budget {
    THRESHOLDS
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| {
            panic!("no budget threshold declared for `{name}`; add one to THRESHOLDS in test.rs")
        })
}

/// Captures the resources metered by `f.env`'s most recent top-level
/// invocation, labelled `name`. Must be called immediately after that
/// invocation: metering resets at the start of the *next* one.
fn measure(name: &'static str, f: &Fixture) -> Budget {
    let r = f.env.cost_estimate().resources();
    Budget {
        name,
        instructions: r.instructions,
        mem_bytes: r.mem_bytes,
        read_entries: r.disk_read_entries + r.memory_read_entries,
        write_entries: r.write_entries,
    }
}

/// Measures every public function once, prints a markdown table (to stdout,
/// and to `$GITHUB_STEP_SUMMARY` when set), and fails if any function is over
/// its budget.
///
/// Run `cargo test --all-features resource_budget_report -- --nocapture` to
/// see the table locally.
#[test]
fn resource_budget_report() {
    let f = Fixture::new();
    let mut rows = std::vec![measure("__constructor", &f)];

    f.mint_to_admin(1_000);
    f.env.mock_all_auths();
    f.vault.fund(&1_000);
    rows.push(measure("fund", &f));

    f.env.mock_all_auths();
    f.vault.register(&f.alice, &300);
    rows.push(measure("register", &f));

    f.env.mock_all_auths();
    f.vault.register(&f.bob, &200);

    f.env.mock_all_auths();
    f.vault.claim(&f.alice);
    rows.push(measure("claim", &f));

    f.set_time(DEADLINE);
    f.env.mock_all_auths();
    f.vault.cancel(&f.bob);
    rows.push(measure("cancel", &f));

    f.env.mock_all_auths();
    f.vault.withdraw(&f.admin, &100);
    rows.push(measure("withdraw", &f));

    f.vault.get_admin();
    rows.push(measure("get_admin", &f));

    f.vault.get_token();
    rows.push(measure("get_token", &f));

    f.vault.get_deadline();
    rows.push(measure("get_deadline", &f));

    f.vault.get_allocation(&f.alice);
    rows.push(measure("get_allocation", &f));

    f.vault.total_allocated();
    rows.push(measure("total_allocated", &f));

    f.vault.total_claimed();
    rows.push(measure("total_claimed", &f));

    f.vault.available();
    rows.push(measure("available", &f));

    let mut table = std::string::String::from(
        "| Function | Instructions | Memory (bytes) | Read entries | Write entries | Status |\n\
         |---|---:|---:|---:|---:|---|\n",
    );
    let mut failures = std::vec::Vec::new();
    for row in &rows {
        let t = threshold_for(row.name);
        let ok = row.instructions <= t.instructions
            && row.mem_bytes <= t.mem_bytes
            && row.read_entries <= t.read_entries
            && row.write_entries <= t.write_entries;
        table.push_str(&std::format!(
            "| `{}` | {} / {} | {} / {} | {} / {} | {} / {} | {} |\n",
            row.name,
            row.instructions,
            t.instructions,
            row.mem_bytes,
            t.mem_bytes,
            row.read_entries,
            t.read_entries,
            row.write_entries,
            t.write_entries,
            if ok { "OK" } else { "OVER BUDGET" },
        ));
        if !ok {
            failures.push(std::format!(
                "{}: instructions {}/{}, mem_bytes {}/{}, read_entries {}/{}, write_entries {}/{}",
                row.name,
                row.instructions,
                t.instructions,
                row.mem_bytes,
                t.mem_bytes,
                row.read_entries,
                t.read_entries,
                row.write_entries,
                t.write_entries,
            ));
        }
    }

    std::println!("\n## Resource budget report\n\n{table}");
    if let Ok(path) = std::env::var("GITHUB_STEP_SUMMARY") {
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = write!(file, "\n## Resource budget report\n\n{table}");
        }
    }

    assert!(
        failures.is_empty(),
        "function(s) exceeded their resource budget (measured/threshold):\n{}\n\nSee docs/BUDGET.md for how to raise a threshold on purpose.",
        failures.join("\n"),
    );
}

// ---------------------------------------------------------------------------
// error reference coverage (issue #10)
// ---------------------------------------------------------------------------
//
// Keeps docs/ERRORS.md honest against src/error.rs without editing error.rs
// itself: every declared `Error` variant must have a row in the doc, and
// every test name that row names must exist and actually assert that error,
// or this test fails.

/// Variants declared in `error.rs` that no test can trigger, because they
/// are unreachable on a deployed (v0.1.0+) vault. Documented in
/// docs/ERRORS.md; kept here so the coverage check does not demand an
/// impossible test for them.
const UNTESTABLE_ERROR_VARIANTS: &[&str] = &["AlreadyInitialized"];

/// Parses `error.rs`'s `#[contracterror] enum Error { Name = N, ... }` into
/// `(variant name, code)` pairs, without depending on a parser crate.
fn declared_error_variants() -> std::vec::Vec<(std::string::String, std::string::String)> {
    let src = include_str!("error.rs");
    let mut out = std::vec::Vec::new();
    for line in src.lines() {
        let line = line.trim();
        let Some(eq_pos) = line.find('=') else {
            continue;
        };
        let name = line[..eq_pos].trim();
        let is_variant = name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && name.chars().all(|c| c.is_ascii_alphanumeric());
        if !is_variant {
            continue;
        }
        let code: std::string::String = line[eq_pos + 1..]
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if code.is_empty() {
            continue;
        }
        out.push((std::string::String::from(name), code));
    }
    out
}

/// One row of `docs/ERRORS.md`'s table: the variant, its code, and the test
/// name(s) in its last column (or `None` for the documented "no test"
/// exception).
struct ErrorDocRow {
    code: std::string::String,
    variant: std::string::String,
    tests: std::vec::Vec<std::string::String>,
}

/// Parses the `| Code | Variant | Meaning | Raised when | Test |` table out
/// of `docs/ERRORS.md`. Only the columns this check needs are extracted;
/// `Meaning` and `Raised when` are free text for a human reader and are not
/// parsed.
fn error_doc_rows() -> std::vec::Vec<ErrorDocRow> {
    let doc = include_str!("../../../docs/ERRORS.md");
    let mut out = std::vec::Vec::new();
    for line in doc.lines() {
        let line = line.trim();
        if !line.starts_with('|') || line.contains("---") || line.starts_with("| Code") {
            continue;
        }
        let cells: std::vec::Vec<&str> = line.split('|').map(str::trim).collect();
        // `| Code | Variant | Meaning | Raised when | Test |` splits (with the
        // leading/trailing `|`) into 7 cells: "", Code, Variant, Meaning,
        // Raised when, Test, "".
        if cells.len() != 7 {
            continue;
        }
        let code = std::string::String::from(cells[1].trim());
        if code.parse::<u32>().is_err() {
            continue;
        }
        let variant = std::string::String::from(cells[2].trim_matches('`'));
        let test_cell = cells[5];
        let tests = if test_cell.contains('`') {
            test_cell
                .split(',')
                .map(|t| std::string::String::from(t.trim().trim_matches('`')))
                .collect()
        } else {
            std::vec::Vec::new()
        };
        out.push(ErrorDocRow {
            code,
            variant,
            tests,
        });
    }
    out
}

#[test]
fn every_error_variant_is_documented_and_tested() {
    let variants = declared_error_variants();
    assert!(
        variants.len() >= 12,
        "expected to parse at least the 12 known Error variants out of \
         error.rs, got {}; the parser in test.rs may need updating",
        variants.len(),
    );

    let doc_rows = error_doc_rows();
    let test_src = include_str!("test.rs");
    let mut problems = std::vec::Vec::new();

    for (name, code) in &variants {
        let Some(row) = doc_rows.iter().find(|r| r.variant == *name) else {
            problems.push(std::format!(
                "`{name}` ({code}) has no row in docs/ERRORS.md"
            ));
            continue;
        };
        if row.code != *code {
            problems.push(std::format!(
                "docs/ERRORS.md lists `{name}` under code {}, but error.rs \
                 defines it as {code}",
                row.code,
            ));
        }

        if UNTESTABLE_ERROR_VARIANTS.contains(&name.as_str()) {
            continue;
        }
        if row.tests.is_empty() {
            problems.push(std::format!(
                "`{name}` ({code}) has no triggering test listed in \
                 docs/ERRORS.md (add one, or add it to \
                 UNTESTABLE_ERROR_VARIANTS in test.rs with a reason)"
            ));
            continue;
        }
        for test_name in &row.tests {
            let declares_fn = test_src.contains(&std::format!("fn {test_name}("));
            if !declares_fn {
                problems.push(std::format!(
                    "docs/ERRORS.md lists `{test_name}` for `{name}`, but \
                     no such test exists in src/test.rs"
                ));
                continue;
            }
            // Most variants are asserted directly as `Error::Name`. The one
            // exception is `InvalidDeadline`, whose deployer-facing error is
            // the host's generic one; its test instead matches the code in
            // the diagnostic event string (`Contract, #4`).
            let asserts_error = test_src.contains(&std::format!("Error::{name}"))
                || test_src.contains(&std::format!("Contract, #{code}"));
            if !asserts_error {
                problems.push(std::format!(
                    "no test in src/test.rs asserts `Error::{name}` (or, for \
                     a deploy-time error, `Contract, #{code}`), though \
                     docs/ERRORS.md claims `{test_name}` does"
                ));
            }
        }
    }

    for row in &doc_rows {
        if !variants.iter().any(|(name, _)| name == &row.variant) {
            problems.push(std::format!(
                "docs/ERRORS.md documents `{}`, which is not declared in \
                 error.rs",
                row.variant,
            ));
        }
    }

    assert!(
        problems.is_empty(),
        "docs/ERRORS.md is out of sync with error.rs:\n{}",
        problems.join("\n"),
    );
}

// ---------------------------------------------------------------------------
// property-based tests for the safety invariant (issue #6)
// ---------------------------------------------------------------------------
//
// Drives the vault through long, random sequences of the actions described
// in docs/DESIGN.md §1 (fund, register, claim, cancel, withdraw, and time
// advancing past the deadline) and asserts, after every single step, the
// invariants from docs/DESIGN.md §2 ("The core invariant") and §6: balance
// accounting never goes negative or out of sync, and funds leave the vault
// only through `claim` and `withdraw`.
//
// Run with more cases locally (the default here is tuned to stay fast in
// CI):
//
//     PROPTEST_CASES=2000 cargo test -p disbursement-vault --all-features \
//         safety_invariant_holds_under_random_action_sequences
//
// A failure prints the minimal failing action sequence (proptest shrinks
// automatically) and, by proptest's default `failure_persistence`, appends
// it to `contracts/disbursement-vault/proptest-regressions/test.txt` (next
// to `src/`, not inside it — that is where `SourceParallel` persistence
// writes) — commit that file so the exact failing sequence replays on the
// next run, anywhere, without needing a separately recorded seed. See
// docs/DESIGN.md §7 ("How we know the property test can fail") for three
// worked examples of a broken invariant and which assertion caught it.

use proptest::prelude::*;

/// One step a random sequence can take. `recipient` is an index, reduced
/// modulo the number of recipients the test fixture has, so every value
/// `proptest` generates is already in range.
#[derive(Debug, Clone)]
enum Action {
    Fund(i128),
    Register {
        recipient: usize,
        amount: i128,
    },
    Claim {
        recipient: usize,
    },
    Cancel {
        recipient: usize,
    },
    Withdraw(i128),
    /// Advances the ledger clock by this many seconds (never backwards, so
    /// the deadline, once passed, stays passed).
    Advance(u64),
}

fn action_strategy() -> impl Strategy<Value = Action> {
    prop_oneof![
        (0i128..=1_000).prop_map(Action::Fund),
        (0usize..3, 0i128..=1_000)
            .prop_map(|(recipient, amount)| Action::Register { recipient, amount }),
        (0usize..3).prop_map(|recipient| Action::Claim { recipient }),
        (0usize..3).prop_map(|recipient| Action::Cancel { recipient }),
        (0i128..=1_000).prop_map(Action::Withdraw),
        (0u64..=2 * DAY * 30).prop_map(Action::Advance),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// The property: whatever order and mix of actions a sequence applies,
    /// the vault's accounting stays consistent and funds move only through
    /// the paths the design allows.
    #[test]
    fn safety_invariant_holds_under_random_action_sequences(
        actions in prop::collection::vec(action_strategy(), 1..30)
    ) {
        let f = Fixture::new();
        // Generously more than 30 steps * the 1_000 max per fund/register
        // amount could ever need, so a `fund` never traps the SAC on an
        // admin balance that is merely a test-setup artifact rather than
        // the property under test.
        f.mint_to_admin(10_000_000);

        let recipients = [f.alice.clone(), f.bob.clone(), f.carol.clone()];
        let mut total_funded: i128 = 0;
        let mut total_withdrawn: i128 = 0;

        for action in actions {
            f.env.mock_all_auths();
            match action {
                Action::Fund(amount) => {
                    if f.vault.try_fund(&amount).is_ok() {
                        total_funded += amount;
                    }
                }
                Action::Register { recipient, amount } => {
                    let _ = f
                        .vault
                        .try_register(&recipients[recipient % recipients.len()], &amount);
                }
                Action::Claim { recipient } => {
                    let _ = f.vault.try_claim(&recipients[recipient % recipients.len()]);
                }
                Action::Cancel { recipient } => {
                    let _ = f.vault.try_cancel(&recipients[recipient % recipients.len()]);
                }
                Action::Withdraw(amount) => {
                    if f.vault.try_withdraw(&f.admin, &amount).is_ok() {
                        total_withdrawn += amount;
                    }
                }
                Action::Advance(delta) => {
                    f.set_time(f.env.ledger().timestamp() + delta);
                }
            }

            let balance = f.token.balance(&f.vault_address);
            let total_allocated = f.vault.total_allocated();
            let total_claimed = f.vault.total_claimed();
            let available = f.vault.available();

            // The core invariant (DESIGN.md §2): pending allocations never
            // exceed the actual token balance, so `withdraw` can never dip
            // into funds owed to a recipient.
            prop_assert!(
                total_allocated >= 0 && total_allocated <= balance,
                "core invariant violated: total_allocated={total_allocated} balance={balance}",
            );
            prop_assert_eq!(
                available,
                balance - total_allocated,
                "available() must equal balance - total_allocated",
            );
            prop_assert!(available >= 0);

            // Bookkeeping consistency: the counter the contract maintains
            // must equal the sum of what is actually recorded as `Pending`.
            let pending_sum: i128 = recipients
                .iter()
                .filter_map(|r| f.vault.get_allocation(r))
                .filter(|a| a.status == AllocationStatus::Pending)
                .map(|a| a.amount)
                .sum();
            prop_assert_eq!(
                pending_sum, total_allocated,
                "total_allocated must equal the sum of Pending allocations",
            );

            // Conservation: `register` and `cancel` never move tokens, so
            // the only paths by which funds can leave the vault are `claim`
            // (tracked by the contract's own total_claimed()) and
            // `withdraw` (tracked by this test, since it is admin-directed
            // and not otherwise counted). If any other path moved funds,
            // or moved the wrong amount, this equality would drift.
            prop_assert_eq!(
                balance,
                total_funded - total_claimed - total_withdrawn,
                "funds left the vault outside of claim/withdraw, or by the wrong amount",
            );
        }
    }
}
