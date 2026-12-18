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
    Address, Env, String, Vec,
};

const DAY: u64 = 86_400;
const HOUR: u64 = 3_600;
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
    RequestNotNeeded = 12,
    OverAskLimit = 13,
    RequestNotPending = 14,
    RequestExpired = 15,
    UnknownRequest = 16,
}

/// Status of a payment request that waits for the owner.
pub const PENDING: u32 = 0;
pub const APPROVED: u32 = 1;
pub const DENIED: u32 = 2;

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub agent: Address,
    pub merchant: Address,
    pub amount: i128,
    pub memo: String,
    pub created_at: u64,
    pub status: u32,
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

/// Spending in one clock hour. The last 25 hours of buckets are kept, so the
/// cap is a true rolling 24 hour window (hour granularity, rounded strictly).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bucket {
    pub hour: u64,
    pub amount: i128,
}

struct Window {
    buckets: Vec<Bucket>,
    spent: i128,
    /// Time at which the oldest counted spending stops counting.
    frees_at: u64,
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
    AskLimit(Address),
    Req(u64),
    NextReq,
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

#[contractevent(topics = ["paused"], data_format = "map")]
pub struct Paused {
    #[topic]
    pub agent: Address,
    pub paused: bool,
}

#[contractevent(topics = ["ask_limit"], data_format = "map")]
pub struct AskLimitSet {
    #[topic]
    pub agent: Address,
    pub limit: i128,
}

#[contractevent(topics = ["requested"], data_format = "map")]
pub struct Requested {
    #[topic]
    pub agent: Address,
    #[topic]
    pub merchant: Address,
    pub id: u64,
    pub amount: i128,
    pub memo: String,
}

#[contractevent(topics = ["approved"], data_format = "map")]
pub struct Approved {
    #[topic]
    pub agent: Address,
    #[topic]
    pub merchant: Address,
    pub id: u64,
    pub amount: i128,
}

#[contractevent(topics = ["denied"], data_format = "map")]
pub struct Denied {
    #[topic]
    pub agent: Address,
    pub id: u64,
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

/// Everything spent in the last 24 hours. Buckets from hours that can no longer
/// be within 24h of now are dropped. The bucket of hour now-24 is still counted,
/// which errs on the safe side: the cap can never be exceeded in any 24h span.
fn current_window(env: &Env, key: &Key) -> Window {
    let now = env.ledger().timestamp();
    let now_hour = now / HOUR;
    let stored: Vec<Bucket> = env
        .storage()
        .persistent()
        .get(key)
        .unwrap_or_else(|| Vec::new(env));
    let mut buckets = Vec::new(env);
    let mut spent: i128 = 0;
    let mut oldest: Option<u64> = None;
    for b in stored.iter() {
        if b.hour + 24 >= now_hour {
            spent += b.amount;
            if oldest.is_none() {
                oldest = Some(b.hour);
            }
            buckets.push_back(b);
        }
    }
    let frees_at = match oldest {
        Some(h) => (h + 25) * HOUR,
        None => now,
    };
    Window {
        buckets,
        spent,
        frees_at,
    }
}

fn add_spend(env: &Env, key: &Key, w: &mut Window, amount: i128) {
    let hour = env.ledger().timestamp() / HOUR;
    let last = w.buckets.len();
    match w.buckets.last() {
        Some(b) if b.hour == hour => {
            w.buckets.set(
                last - 1,
                Bucket {
                    hour,
                    amount: b.amount + amount,
                },
            );
        }
        _ => w.buckets.push_back(Bucket { hour, amount }),
    }
    w.spent += amount;
    env.storage().persistent().set(key, &w.buckets);
    bump(env, key);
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
        Paused { agent, paused }.publish(&env);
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
        add_spend(&env, &wkey, &mut window, amount);
        if mcap.is_some() {
            add_spend(&env, &mwkey, &mut mwindow, amount);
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

    /// Largest amount the agent may ask the owner to approve (0 = no asking).
    pub fn set_ask_limit(env: Env, agent: Address, limit: i128) {
        owner(&env).require_auth();
        get_policy(&env, &agent);
        if limit < 0 {
            panic_with_error!(&env, Error::InvalidPolicy);
        }
        let key = Key::AskLimit(agent.clone());
        env.storage().persistent().set(&key, &limit);
        bump(&env, &key);
        AskLimitSet { agent, limit }.publish(&env);
    }

    /// For a payment above the per-payment cap: the agent files a request and
    /// the owner approves or denies it. Nothing moves until the owner signs.
    pub fn request(env: Env, agent: Address, merchant: Address, amount: i128, memo: String) -> u64 {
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
        if amount <= policy.per_payment {
            panic_with_error!(&env, Error::RequestNotNeeded);
        }
        let limit: i128 = env
            .storage()
            .persistent()
            .get(&Key::AskLimit(agent.clone()))
            .unwrap_or(0);
        if amount > limit {
            panic_with_error!(&env, Error::OverAskLimit);
        }
        if policy.merchants_only
            && !env
                .storage()
                .persistent()
                .has(&Key::Merchant(agent.clone(), merchant.clone()))
        {
            panic_with_error!(&env, Error::MerchantNotAllowed);
        }
        let id: u64 = env.storage().instance().get(&Key::NextReq).unwrap_or(1);
        env.storage().instance().set(&Key::NextReq, &(id + 1));
        let req = Request {
            agent: agent.clone(),
            merchant: merchant.clone(),
            amount,
            memo: memo.clone(),
            created_at: env.ledger().timestamp(),
            status: PENDING,
        };
        let key = Key::Req(id);
        env.storage().persistent().set(&key, &req);
        bump(&env, &key);
        Requested {
            agent,
            merchant,
            id,
            amount,
            memo,
        }
        .publish(&env);
        id
    }

    /// Owner approves a pending request within 24 hours; the payment is made now.
    /// It is the owner's own decision, so it does not use up the agent's 24h cap.
    pub fn approve(env: Env, id: u64) {
        owner(&env).require_auth();
        let key = Key::Req(id);
        let mut req: Request = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, Error::UnknownRequest));
        if req.status != PENDING {
            panic_with_error!(&env, Error::RequestNotPending);
        }
        if env.ledger().timestamp() >= req.created_at + DAY {
            panic_with_error!(&env, Error::RequestExpired);
        }
        req.status = APPROVED;
        env.storage().persistent().set(&key, &req);
        bump(&env, &key);

        let tkey = Key::Total(req.agent.clone());
        let total: i128 = env.storage().persistent().get(&tkey).unwrap_or(0) + req.amount;
        env.storage().persistent().set(&tkey, &total);
        bump(&env, &tkey);

        token_client(&env).transfer(&env.current_contract_address(), &req.merchant, &req.amount);
        Approved {
            agent: req.agent,
            merchant: req.merchant,
            id,
            amount: req.amount,
        }
        .publish(&env);
    }

    pub fn deny(env: Env, id: u64) {
        owner(&env).require_auth();
        let key = Key::Req(id);
        let mut req: Request = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, Error::UnknownRequest));
        if req.status != PENDING {
            panic_with_error!(&env, Error::RequestNotPending);
        }
        req.status = DENIED;
        env.storage().persistent().set(&key, &req);
        bump(&env, &key);
        Denied {
            agent: req.agent,
            id,
        }
        .publish(&env);
    }

    pub fn get_request(env: Env, id: u64) -> Request {
        env.storage()
            .persistent()
            .get(&Key::Req(id))
            .unwrap_or_else(|| panic_with_error!(&env, Error::UnknownRequest))
    }

    pub fn ask_limit(env: Env, agent: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&Key::AskLimit(agent))
            .unwrap_or(0)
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
            window_resets_at: window.frees_at,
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
