extern crate std;

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};
use soroban_sdk::{token::StellarAssetClient, Address, Env, String};

struct Setup<'a> {
    env: Env,
    ps: PurseStringsClient<'a>,
    token: token::Client<'a>,
    owner: Address,
    agent: Address,
    shop: Address,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|l| l.timestamp = 1_000_000);

    let issuer = Address::generate(&env);
    let sac = env.register_stellar_asset_contract_v2(issuer);
    let token = token::Client::new(&env, &sac.address());
    let minter = StellarAssetClient::new(&env, &sac.address());

    let owner = Address::generate(&env);
    let agent = Address::generate(&env);
    let shop = Address::generate(&env);

    let id = env.register(PurseStrings, ());
    let ps = PurseStringsClient::new(&env, &id);
    ps.init(&owner, &sac.address());
    minter.mint(&id, &10_000);

    Setup {
        env,
        ps,
        token,
        owner,
        agent,
        shop,
    }
}

fn memo(env: &Env, s: &str) -> String {
    String::from_str(env, s)
}

#[test]
fn pays_within_limits_and_reports_status() {
    let s = setup();
    s.ps.set_policy(&s.agent, &100, &250, &0, &false);
    let left = s.ps.pay(&s.agent, &s.shop, &100, &memo(&s.env, "api call"));
    assert_eq!(left, 150);
    assert_eq!(s.token.balance(&s.shop), 100);
    let st = s.ps.status(&s.agent);
    assert_eq!(st.spent_today, 100);
    assert_eq!(st.remaining_today, 150);
    assert_eq!(st.total_spent, 100);
    assert_eq!(s.ps.balance(), 9_900);
}

#[test]
fn blocks_payment_over_per_payment_cap() {
    let s = setup();
    s.ps.set_policy(&s.agent, &100, &250, &0, &false);
    let r = s.ps.try_pay(&s.agent, &s.shop, &101, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::OverPerPaymentLimit))));
    assert_eq!(s.token.balance(&s.shop), 0);
}

#[test]
fn blocks_payment_over_daily_cap_and_frees_it_on_a_rolling_basis() {
    let s = setup();
    s.ps.set_policy(&s.agent, &100, &250, &0, &false);
    s.ps.pay(&s.agent, &s.shop, &100, &memo(&s.env, "1"));
    s.ps.pay(&s.agent, &s.shop, &100, &memo(&s.env, "2"));
    let r = s.ps.try_pay(&s.agent, &s.shop, &60, &memo(&s.env, "3"));
    assert_eq!(r, Err(Ok(err(Error::OverDailyLimit))));
    s.ps.pay(&s.agent, &s.shop, &50, &memo(&s.env, "fits"));

    // Exactly 24h later the old spending may still be inside the window
    // (hour buckets round strictly), so the cap still holds...
    s.env
        .ledger()
        .with_mut(|l| l.timestamp = 1_000_000 + DAY);
    let r = s.ps.try_pay(&s.agent, &s.shop, &100, &memo(&s.env, "too soon"));
    assert_eq!(r, Err(Ok(err(Error::OverDailyLimit))));
    // ...and once the hour has fully aged out the allowance is free again.
    s.env
        .ledger()
        .with_mut(|l| l.timestamp = 1_000_000 + DAY + 3_600);
    s.ps.pay(&s.agent, &s.shop, &100, &memo(&s.env, "next day"));
    assert_eq!(s.ps.status(&s.agent).spent_today, 100);
    assert_eq!(s.ps.status(&s.agent).total_spent, 350);
}

#[test]
fn paused_agent_cannot_pay_until_unpaused() {
    let s = setup();
    s.ps.set_policy(&s.agent, &100, &250, &0, &false);
    s.ps.set_paused(&s.agent, &true);
    let r = s.ps.try_pay(&s.agent, &s.shop, &10, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::AgentPaused))));
    s.ps.set_paused(&s.agent, &false);
    s.ps.pay(&s.agent, &s.shop, &10, &memo(&s.env, "x"));
}

#[test]
fn expired_policy_blocks_payment() {
    let s = setup();
    s.ps.set_policy(&s.agent, &100, &250, &1_000_500, &false);
    s.ps.pay(&s.agent, &s.shop, &10, &memo(&s.env, "ok"));
    s.env.ledger().with_mut(|l| l.timestamp = 1_000_500);
    let r = s.ps.try_pay(&s.agent, &s.shop, &10, &memo(&s.env, "late"));
    assert_eq!(r, Err(Ok(err(Error::PolicyExpired))));
}

#[test]
fn merchants_only_policy_and_merchant_cap() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    s.ps.set_policy(&s.agent, &100, &500, &0, &true);
    s.ps.allow_merchant(&s.agent, &s.shop, &120);

    let r = s.ps.try_pay(&s.agent, &stranger, &10, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::MerchantNotAllowed))));

    s.ps.pay(&s.agent, &s.shop, &100, &memo(&s.env, "a"));
    let r = s.ps.try_pay(&s.agent, &s.shop, &30, &memo(&s.env, "b"));
    assert_eq!(r, Err(Ok(err(Error::OverMerchantLimit))));
    assert_eq!(s.ps.merchant_cap(&s.agent, &s.shop), 120);

    s.ps.allow_merchant(&s.agent, &s.shop, &0);
    let r = s.ps.try_pay(&s.agent, &s.shop, &10, &memo(&s.env, "removed"));
    assert_eq!(r, Err(Ok(err(Error::MerchantNotAllowed))));
}

#[test]
fn unknown_agent_and_bad_amounts_are_rejected() {
    let s = setup();
    let r = s.ps.try_pay(&s.agent, &s.shop, &10, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::UnknownAgent))));
    s.ps.set_policy(&s.agent, &100, &250, &0, &false);
    let r = s.ps.try_pay(&s.agent, &s.shop, &0, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::InvalidAmount))));
    let r = s.ps.try_set_policy(&s.agent, &300, &250, &0, &false);
    assert_eq!(r, Err(Ok(err(Error::InvalidPolicy))));
}

#[test]
fn init_twice_fails_and_owner_can_withdraw() {
    let s = setup();
    let r = s.ps.try_init(&s.owner, &s.token.address);
    assert_eq!(r, Err(Ok(err(Error::AlreadyInitialized))));
    s.ps.withdraw(&s.owner, &4_000);
    assert_eq!(s.token.balance(&s.owner), 4_000);
    assert_eq!(s.ps.balance(), 6_000);
}

#[test]
fn pay_requires_the_agent_signature() {
    let s = setup();
    s.ps.set_policy(&s.agent, &100, &250, &0, &false);
    s.ps.pay(&s.agent, &s.shop, &5, &memo(&s.env, "x"));
    let auths = s.env.auths();
    assert_eq!(auths[0].0, s.agent);
}

fn err(e: Error) -> soroban_sdk::Error {
    soroban_sdk::Error::from_contract_error(e as u32)
}

#[test]
fn over_cap_payment_waits_for_owner_approval() {
    let s = setup();
    s.ps.set_policy(&s.agent, &100, &250, &0, &false);
    s.ps.set_ask_limit(&s.agent, &1_000);
    let r = s.ps.try_pay(&s.agent, &s.shop, &400, &memo(&s.env, "gpu hour"));
    assert_eq!(r, Err(Ok(err(Error::OverPerPaymentLimit))));

    let id = s.ps.request(&s.agent, &s.shop, &400, &memo(&s.env, "gpu hour"));
    assert_eq!(s.token.balance(&s.shop), 0, "nothing moves on request");
    assert_eq!(s.ps.get_request(&id).status, PENDING);

    s.ps.approve(&id);
    assert_eq!(s.token.balance(&s.shop), 400);
    assert_eq!(s.ps.get_request(&id).status, APPROVED);
    assert_eq!(s.ps.status(&s.agent).total_spent, 400);
    assert_eq!(s.ps.status(&s.agent).spent_today, 0, "owner's choice, not the agent's cap");

    let r = s.ps.try_approve(&id);
    assert_eq!(r, Err(Ok(err(Error::RequestNotPending))), "no double payment");
}

#[test]
fn denied_and_expired_requests_never_pay() {
    let s = setup();
    s.ps.set_policy(&s.agent, &100, &250, &0, &false);
    s.ps.set_ask_limit(&s.agent, &1_000);
    let a = s.ps.request(&s.agent, &s.shop, &500, &memo(&s.env, "suspicious"));
    s.ps.deny(&a);
    assert_eq!(s.ps.try_approve(&a), Err(Ok(err(Error::RequestNotPending))));

    let b = s.ps.request(&s.agent, &s.shop, &300, &memo(&s.env, "late"));
    s.env.ledger().with_mut(|l| l.timestamp = 1_000_000 + DAY);
    assert_eq!(s.ps.try_approve(&b), Err(Ok(err(Error::RequestExpired))));
    assert_eq!(s.token.balance(&s.shop), 0);
    assert_eq!(s.ps.try_approve(&99), Err(Ok(err(Error::UnknownRequest))));
}

#[test]
fn request_rules() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    s.ps.set_policy(&s.agent, &100, &250, &0, &true);
    s.ps.allow_merchant(&s.agent, &s.shop, &100);
    // No ask limit set: asking is off.
    let r = s.ps.try_request(&s.agent, &s.shop, &200, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::OverAskLimit))));
    s.ps.set_ask_limit(&s.agent, &300);
    let r = s.ps.try_request(&s.agent, &s.shop, &50, &memo(&s.env, "small"));
    assert_eq!(r, Err(Ok(err(Error::RequestNotNeeded))));
    let r = s.ps.try_request(&s.agent, &s.shop, &301, &memo(&s.env, "big"));
    assert_eq!(r, Err(Ok(err(Error::OverAskLimit))));
    let r = s.ps.try_request(&s.agent, &stranger, &200, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::MerchantNotAllowed))));
    s.ps.set_paused(&s.agent, &true);
    let r = s.ps.try_request(&s.agent, &s.shop, &200, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::AgentPaused))));
}

#[test]
fn only_the_owner_can_approve_or_change_rules() {
    let env = Env::default();
    env.ledger().with_mut(|l| l.timestamp = 1_000_000);
    let issuer = Address::generate(&env);
    let sac = env.register_stellar_asset_contract_v2(issuer);
    let owner = Address::generate(&env);
    let agent = Address::generate(&env);
    let shop = Address::generate(&env);
    let id = env.register(PurseStrings, ());
    let ps = PurseStringsClient::new(&env, &id);
    env.mock_all_auths();
    ps.init(&owner, &sac.address());
    StellarAssetClient::new(&env, &sac.address()).mint(&id, &10_000);
    ps.set_policy(&agent, &100, &250, &0, &false);
    ps.set_ask_limit(&agent, &1_000);
    let req = ps.request(&agent, &shop, &500, &memo(&env, "x"));

    // From here on only the agent signs: every owner action must fail.
    use soroban_sdk::testutils::{MockAuth, MockAuthInvoke};
    use soroban_sdk::IntoVal;
    let agent_signs = |fn_name: &'static str, args: soroban_sdk::Vec<soroban_sdk::Val>| {
        env.mock_auths(&[MockAuth {
            address: &agent,
            invoke: &MockAuthInvoke {
                contract: &id,
                fn_name,
                args,
                sub_invokes: &[],
            },
        }]);
    };
    agent_signs("approve", (req,).into_val(&env));
    assert!(ps.try_approve(&req).is_err());
    agent_signs("withdraw", (agent.clone(), 5_000_i128).into_val(&env));
    assert!(ps.try_withdraw(&agent, &5_000).is_err());
    agent_signs("set_policy", (agent.clone(), 9_999_i128, 9_999_i128, 0_u64, false).into_val(&env));
    assert!(ps.try_set_policy(&agent, &9_999, &9_999, &0, &false).is_err());
    agent_signs("set_paused", (agent.clone(), false).into_val(&env));
    assert!(ps.try_set_paused(&agent, &false).is_err());
    assert_eq!(ps.balance(), 10_000, "nothing moved");
}

#[test]
fn spending_late_in_one_day_counts_against_early_next_day() {
    // A fixed daily window would allow 250 at 23:00 and 250 again at 01:00.
    let s = setup();
    s.ps.set_policy(&s.agent, &250, &250, &0, &false);
    s.ps.pay(&s.agent, &s.shop, &250, &memo(&s.env, "evening"));
    s.env.ledger().with_mut(|l| l.timestamp = 1_000_000 + 2 * 3_600);
    let r = s.ps.try_pay(&s.agent, &s.shop, &1, &memo(&s.env, "two hours later"));
    assert_eq!(r, Err(Ok(err(Error::OverDailyLimit))));
    s.env.ledger().with_mut(|l| l.timestamp = 1_000_000 + 20 * 3_600);
    let r = s.ps.try_pay(&s.agent, &s.shop, &1, &memo(&s.env, "twenty hours later"));
    assert_eq!(r, Err(Ok(err(Error::OverDailyLimit))));
}

#[test]
fn random_spending_never_breaks_the_rolling_cap() {
    // Invariant check over many pseudo-random payments and clock moves:
    // within any 24h window the agent never spends more than `daily`,
    // and no single payment exceeds `per_payment`.
    let s = setup();
    StellarAssetClient::new(&s.env, &s.token.address).mint(&s.ps.address, &1_000_000_000);
    s.ps.set_policy(&s.agent, &100, &250, &0, &false);
    let mut seed: u64 = 0x5eed;
    let mut rng = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        seed >> 33
    };
    let mut now: u64 = 1_000_000;
    let mut paid: std::vec::Vec<(u64, i128)> = std::vec::Vec::new();
    for _ in 0..400 {
        now += rng() % 9_000;
        s.env.ledger().with_mut(|l| l.timestamp = now);
        let amount = (rng() % 160) as i128 + 1;
        if s.ps
            .try_pay(&s.agent, &s.shop, &amount, &memo(&s.env, "r"))
            .is_ok()
        {
            assert!(amount <= 100);
            paid.push((now, amount));
        }
    }
    assert!(paid.len() > 50, "test should exercise many successful payments");
    for (i, (t0, _)) in paid.iter().enumerate() {
        let in_window: i128 = paid[i..]
            .iter()
            .take_while(|(t, _)| *t < t0 + DAY)
            .map(|(_, a)| *a)
            .sum();
        assert!(in_window <= 250, "spent {in_window} within 24h of {t0}");
    }
}
