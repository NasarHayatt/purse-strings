#![no_std]
//! Purse Strings: spending limits for AI agents on Stellar.
//!
//! An owner funds the contract with a token (XLM, USDC or any SAC token) and
//! gives each agent key a policy: a per-payment cap, a rolling 24 hour cap,
//! an expiry, and an optional list of approved merchants with their own caps.
//! The agent can only move money by calling `pay`, so a leaked agent key or a
//! confused model can never spend more than its policy allows.

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, token,
    Address, Env, String,
};

const DAY: u64 = 86_400;
const TTL_BUMP: u32 = 518_400; // about 30 days of ledgers
const TTL_THRESHOLD: u32 = 120_960; // about 7 days

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    UnknownAgent = 3,
    AgentPaused = 4,
    PolicyExpired = 5,
    OverPerPaymentLimit = 6,
    OverDailyLimit = 7,
    MerchantNotAllowed = 8,
    OverMerchantLimit = 9,
    InvalidAmount = 10,
    InvalidPolicy = 11,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Policy {
    /// Largest single payment, in token base units.
    pub per_payment: i128,
    /// Most the agent may spend in any 24 hour window.
    pub daily: i128,
    /// Ledger timestamp after which the agent can no longer pay. 0 = never.
    pub expires_at: u64,
    /// If true, only merchants added with `allow_merchant` can be paid.
    pub merchants_only: bool,
    pub paused: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Window {
    pub start: u64,
    pub spent: i128,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentStatus {
    pub policy: Policy,
    pub spent_today: i128,
    pub remaining_today: i128,
    pub window_resets_at: u64,
    pub total_spent: i128,
}

#[contracttype]
enum Key {
    Owner,
    Token,
    Policy(Address),
    Window(Address),
    Total(Address),
    Merchant(Address, Address),
    MerchantWindow(Address, Address),
}

#[contractevent(topics = ["paid"], data_format = "map")]
pub struct Paid {
    #[topic]
    pub agent: Address,
    #[topic]
    pub merchant: Address,
    pub amount: i128,
    pub memo: String,
    pub spent_today: i128,
}

#[contractevent(topics = ["policy"], data_format = "map")]
pub struct PolicySet {
    #[topic]
    pub agent: Address,
    pub per_payment: i128,
    pub daily: i128,
    pub expires_at: u64,
    pub merchants_only: bool,
    pub paused: bool,
}

#[contractevent(topics = ["merchant"], data_format = "map")]
pub struct MerchantSet {
    #[topic]
    pub agent: Address,
    #[topic]
    pub merchant: Address,
    pub daily_cap: i128,
}

#[contract]
pub struct PurseStrings;

fn owner(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&Key::Owner)
        .unwrap_or_else(|| panic_with_error!(env, Error::NotInitialized))
}

fn token_client(env: &Env) -> token::Client<'_> {
    let addr: Address = env
        .storage()
        .instance()
        .get(&Key::Token)
        .unwrap_or_else(|| panic_with_error!(env, Error::NotInitialized));
    token::Client::new(env, &addr)
}

fn bump(env: &Env, key: &Key) {
    env.storage()
        .persistent()
        .extend_ttl(key, TTL_THRESHOLD, TTL_BUMP);
}

fn get_policy(env: &Env, agent: &Address) -> Policy {
    let key = Key::Policy(agent.clone());
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| panic_with_error!(env, Error::UnknownAgent))
}

/// Returns the window to use now: the stored one, or a fresh one if 24h passed.
fn current_window(env: &Env, key: &Key) -> Window {
    let now = env.ledger().timestamp();
    match env.storage().persistent().get::<Key, Window>(key) {
        Some(w) if now < w.start + DAY => w,
        _ => Window { start: now, spent: 0 },
    }
}

fn check_policy(env: &Env, p: &Policy) {
    if p.per_payment <= 0 || p.daily <= 0 || p.per_payment > p.daily {
        panic_with_error!(env, Error::InvalidPolicy);
    }
}

#[contractimpl]
impl PurseStrings {
    /// One-time setup: who owns the funds and which token the agents spend.
    pub fn init(env: Env, owner: Address, token: Address) {
        if env.storage().instance().has(&Key::Owner) {
            panic_with_error!(&env, Error::AlreadyInitialized);
        }
        owner.require_auth();
        env.storage().instance().set(&Key::Owner, &owner);
        env.storage().instance().set(&Key::Token, &token);
        env.storage().instance().extend_ttl(TTL_THRESHOLD, TTL_BUMP);
    }

    /// Create or replace an agent's policy. Spending history is kept.
    pub fn set_policy(
        env: Env,
        agent: Address,
        per_payment: i128,
        daily: i128,
        expires_at: u64,
        merchants_only: bool,
    ) {
        owner(&env).require_auth();
        let policy = Policy {
            per_payment,
            daily,
            expires_at,
            merchants_only,
            paused: false,
        };
        check_policy(&env, &policy);
        let key = Key::Policy(agent.clone());
        env.storage().persistent().set(&key, &policy);
        bump(&env, &key);
        PolicySet {
            agent,
            per_payment,
            daily,
            expires_at,
            merchants_only,
            paused: false,
        }
        .publish(&env);
    }

    /// Freeze or unfreeze an agent instantly (the "kill switch").
    pub fn set_paused(env: Env, agent: Address, paused: bool) {
        owner(&env).require_auth();
        let mut policy = get_policy(&env, &agent);
        policy.paused = paused;
        let key = Key::Policy(agent.clone());
        env.storage().persistent().set(&key, &policy);
        bump(&env, &key);
        PolicySet {
            agent,
            per_payment: policy.per_payment,
            daily: policy.daily,
            expires_at: policy.expires_at,
            merchants_only: policy.merchants_only,
            paused,
        }
        .publish(&env);
    }

    /// Approve a merchant for an agent, with its own 24h cap (0 removes it).
    pub fn allow_merchant(env: Env, agent: Address, merchant: Address, daily_cap: i128) {
        owner(&env).require_auth();
        get_policy(&env, &agent);
        if daily_cap < 0 {
            panic_with_error!(&env, Error::InvalidPolicy);
        }
        let key = Key::Merchant(agent.clone(), merchant.clone());
        if daily_cap == 0 {
            env.storage().persistent().remove(&key);
        } else {
            env.storage().persistent().set(&key, &daily_cap);
            bump(&env, &key);
        }
        MerchantSet {
            agent,
            merchant,
            daily_cap,
        }
        .publish(&env);
    }

    /// The only way an agent can move money. Signed by the agent key.
    pub fn pay(env: Env, agent: Address, merchant: Address, amount: i128, memo: String) -> i128 {
        agent.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, Error::InvalidAmount);
        }
        let policy = get_policy(&env, &agent);
        if policy.paused {
            panic_with_error!(&env, Error::AgentPaused);
        }
        if policy.expires_at != 0 && env.ledger().timestamp() >= policy.expires_at {
            panic_with_error!(&env, Error::PolicyExpired);
        }
        if amount > policy.per_payment {
            panic_with_error!(&env, Error::OverPerPaymentLimit);
        }

        let wkey = Key::Window(agent.clone());
        let mut window = current_window(&env, &wkey);
        if window.spent + amount > policy.daily {
            panic_with_error!(&env, Error::OverDailyLimit);
        }

        let mkey = Key::Merchant(agent.clone(), merchant.clone());
        let mcap: Option<i128> = env.storage().persistent().get(&mkey);
        let mwkey = Key::MerchantWindow(agent.clone(), merchant.clone());
        let mut mwindow = current_window(&env, &mwkey);
        match mcap {
            Some(cap) => {
                if mwindow.spent + amount > cap {
                    panic_with_error!(&env, Error::OverMerchantLimit);
                }
            }
            None => {
                if policy.merchants_only {
                    panic_with_error!(&env, Error::MerchantNotAllowed);
                }
            }
        }

        // Effects before the external call.
        window.spent += amount;
        env.storage().persistent().set(&wkey, &window);
        bump(&env, &wkey);
        if mcap.is_some() {
            mwindow.spent += amount;
            env.storage().persistent().set(&mwkey, &mwindow);
            bump(&env, &mwkey);
        }
        let tkey = Key::Total(agent.clone());
        let total: i128 = env.storage().persistent().get(&tkey).unwrap_or(0) + amount;
        env.storage().persistent().set(&tkey, &total);
        bump(&env, &tkey);

        token_client(&env).transfer(&env.current_contract_address(), &merchant, &amount);

        Paid {
            agent,
            merchant,
            amount,
            memo,
            spent_today: window.spent,
        }
        .publish(&env);
        policy.daily - window.spent
    }

    /// Owner takes funds back out of the contract.
    pub fn withdraw(env: Env, to: Address, amount: i128) {
        owner(&env).require_auth();
        if amount <= 0 {
            panic_with_error!(&env, Error::InvalidAmount);
        }
        token_client(&env).transfer(&env.current_contract_address(), &to, &amount);
    }

    pub fn status(env: Env, agent: Address) -> AgentStatus {
        let policy = get_policy(&env, &agent);
        let window = current_window(&env, &Key::Window(agent.clone()));
        let total: i128 = env
            .storage()
            .persistent()
            .get(&Key::Total(agent))
            .unwrap_or(0);
        AgentStatus {
            remaining_today: policy.daily - window.spent,
            spent_today: window.spent,
            window_resets_at: window.start + DAY,
            total_spent: total,
            policy,
        }
    }

    pub fn merchant_cap(env: Env, agent: Address, merchant: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&Key::Merchant(agent, merchant))
            .unwrap_or(0)
    }

    pub fn balance(env: Env) -> i128 {
        token_client(&env).balance(&env.current_contract_address())
    }

    pub fn owner(env: Env) -> Address {
        owner(&env)
    }

    pub fn token(env: Env) -> Address {
        env.storage()
            .instance()
            .get(&Key::Token)
            .unwrap_or_else(|| panic_with_error!(&env, Error::NotInitialized))
    }
}

#[cfg(test)]
mod test;
