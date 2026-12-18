extern crate std;

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};
use soroban_sdk::{token::StellarAssetClient, Address, Env, String};

struct Setup<'a> {
    env: Env,
    leash: LeashClient<'a>,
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

    let id = env.register(Leash, ());
    let leash = LeashClient::new(&env, &id);
    leash.init(&owner, &sac.address());
    minter.mint(&id, &10_000);

    Setup {
        env,
        leash,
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
    s.leash.set_policy(&s.agent, &100, &250, &0, &false);
    let left = s.leash.pay(&s.agent, &s.shop, &100, &memo(&s.env, "api call"));
    assert_eq!(left, 150);
    assert_eq!(s.token.balance(&s.shop), 100);
    let st = s.leash.status(&s.agent);
    assert_eq!(st.spent_today, 100);
    assert_eq!(st.remaining_today, 150);
    assert_eq!(st.total_spent, 100);
    assert_eq!(s.leash.balance(), 9_900);
}

#[test]
fn blocks_payment_over_per_payment_cap() {
    let s = setup();
    s.leash.set_policy(&s.agent, &100, &250, &0, &false);
    let r = s.leash.try_pay(&s.agent, &s.shop, &101, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::OverPerPaymentLimit))));
    assert_eq!(s.token.balance(&s.shop), 0);
}

#[test]
fn blocks_payment_over_daily_cap_then_resets_after_24h() {
    let s = setup();
    s.leash.set_policy(&s.agent, &100, &250, &0, &false);
    s.leash.pay(&s.agent, &s.shop, &100, &memo(&s.env, "1"));
    s.leash.pay(&s.agent, &s.shop, &100, &memo(&s.env, "2"));
    let r = s.leash.try_pay(&s.agent, &s.shop, &60, &memo(&s.env, "3"));
    assert_eq!(r, Err(Ok(err(Error::OverDailyLimit))));
    s.leash.pay(&s.agent, &s.shop, &50, &memo(&s.env, "fits"));

    s.env
        .ledger()
        .with_mut(|l| l.timestamp = 1_000_000 + DAY);
    s.leash.pay(&s.agent, &s.shop, &100, &memo(&s.env, "next day"));
    assert_eq!(s.leash.status(&s.agent).spent_today, 100);
    assert_eq!(s.leash.status(&s.agent).total_spent, 350);
}

#[test]
fn paused_agent_cannot_pay_until_unpaused() {
    let s = setup();
    s.leash.set_policy(&s.agent, &100, &250, &0, &false);
    s.leash.set_paused(&s.agent, &true);
    let r = s.leash.try_pay(&s.agent, &s.shop, &10, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::AgentPaused))));
    s.leash.set_paused(&s.agent, &false);
    s.leash.pay(&s.agent, &s.shop, &10, &memo(&s.env, "x"));
}

#[test]
fn expired_policy_blocks_payment() {
    let s = setup();
    s.leash.set_policy(&s.agent, &100, &250, &1_000_500, &false);
    s.leash.pay(&s.agent, &s.shop, &10, &memo(&s.env, "ok"));
    s.env.ledger().with_mut(|l| l.timestamp = 1_000_500);
    let r = s.leash.try_pay(&s.agent, &s.shop, &10, &memo(&s.env, "late"));
    assert_eq!(r, Err(Ok(err(Error::PolicyExpired))));
}

#[test]
fn merchants_only_policy_and_merchant_cap() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    s.leash.set_policy(&s.agent, &100, &500, &0, &true);
    s.leash.allow_merchant(&s.agent, &s.shop, &120);

    let r = s.leash.try_pay(&s.agent, &stranger, &10, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::MerchantNotAllowed))));

    s.leash.pay(&s.agent, &s.shop, &100, &memo(&s.env, "a"));
    let r = s.leash.try_pay(&s.agent, &s.shop, &30, &memo(&s.env, "b"));
    assert_eq!(r, Err(Ok(err(Error::OverMerchantLimit))));
    assert_eq!(s.leash.merchant_cap(&s.agent, &s.shop), 120);

    s.leash.allow_merchant(&s.agent, &s.shop, &0);
    let r = s.leash.try_pay(&s.agent, &s.shop, &10, &memo(&s.env, "removed"));
    assert_eq!(r, Err(Ok(err(Error::MerchantNotAllowed))));
}

#[test]
fn unknown_agent_and_bad_amounts_are_rejected() {
    let s = setup();
    let r = s.leash.try_pay(&s.agent, &s.shop, &10, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::UnknownAgent))));
    s.leash.set_policy(&s.agent, &100, &250, &0, &false);
    let r = s.leash.try_pay(&s.agent, &s.shop, &0, &memo(&s.env, "x"));
    assert_eq!(r, Err(Ok(err(Error::InvalidAmount))));
    let r = s.leash.try_set_policy(&s.agent, &300, &250, &0, &false);
    assert_eq!(r, Err(Ok(err(Error::InvalidPolicy))));
}

#[test]
fn init_twice_fails_and_owner_can_withdraw() {
    let s = setup();
    let r = s.leash.try_init(&s.owner, &s.token.address);
    assert_eq!(r, Err(Ok(err(Error::AlreadyInitialized))));
    s.leash.withdraw(&s.owner, &4_000);
    assert_eq!(s.token.balance(&s.owner), 4_000);
    assert_eq!(s.leash.balance(), 6_000);
}

#[test]
fn pay_requires_the_agent_signature() {
    let s = setup();
    s.leash.set_policy(&s.agent, &100, &250, &0, &false);
    s.leash.pay(&s.agent, &s.shop, &5, &memo(&s.env, "x"));
    let auths = s.env.auths();
    assert_eq!(auths[0].0, s.agent);
}

fn err(e: Error) -> soroban_sdk::Error {
    soroban_sdk::Error::from_contract_error(e as u32)
}
