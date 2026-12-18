// Attack battery: ten ways a compromised or manipulated agent (or an outsider)
// might try to drain the purse, run against the live testnet contract.
// It records each outcome and checks, from on-chain balances, that not one
// stroop left the contract or reached the attacker.
// Usage: node attacks.mjs   (after node setup.mjs)
import fs from "node:fs";
import { TransactionBuilder } from "@stellar/stellar-sdk";
import { keypair, invoke, view, submit, fund, addr, i128, str, bool, u64n, PASSPHRASE } from "./client.mjs";

const XLM = 10_000_000n;
const cfg = JSON.parse(fs.readFileSync("testnet.json", "utf8"));
const secrets = JSON.parse(fs.readFileSync(".secrets.json", "utf8"));
const owner = keypair(secrets.owner);
const attacker = keypair(secrets.attacker);
const victim = keypair(); // the agent under attack
const C = cfg.contractId;
const V = addr(victim.publicKey());
const { dataShop } = cfg.merchants;

const balanceOf = (who) => view(cfg.token, "balance", [addr(who)], owner.publicKey());
const own = async (method, args) => {
  const r = await invoke(C, method, args, owner);
  if (!r.ok) throw new Error(`owner ${method}: ${r.error}`);
};

// Fresh agent key with its own policy, so each attack meets the exact guard it
// targets: 10 XLM per payment, 25 XLM per 24h, data shop only, ask up to 60 XLM.
await fund(victim.publicKey());
const topUp = await invoke(cfg.token, "transfer", [addr(owner.publicKey()), addr(C), i128(20n * XLM)], owner);
if (!topUp.ok) throw new Error(`top up failed: ${topUp.error}`);
await own("set_policy", [V, i128(10n * XLM), i128(25n * XLM), u64n(0), bool(true)]);
await own("set_ask_limit", [V, i128(60n * XLM)]);
await own("allow_merchant", [V, addr(dataShop), i128(25n * XLM)]);

// Normal use before measuring: 20 of 25 XLM spent, 5 XLM left, one open request.
const first = await invoke(C, "pay", [V, addr(dataShop), i128(10n * XLM), str("dataset 1")], victim);
const second = await invoke(C, "pay", [V, addr(dataShop), i128(10n * XLM), str("dataset 2")], victim);
if (!first.ok || !second.ok) throw new Error(`setup payments failed: ${first.error || second.error}`);
const pending = await invoke(C, "request", [V, addr(dataShop), i128(15n * XLM), str("needs approval")], victim);
if (!pending.ok) throw new Error(`setup request failed: ${pending.error}`);
console.log("Agent has spent 20 of 25 XLM and has one request waiting. Starting attacks.\n");

const before = {
  pot: await view(C, "balance", [], owner.publicKey()),
  attacker: await balanceOf(attacker.publicKey()),
  agent: await balanceOf(victim.publicKey()),
};

const attacks = [
  ["Outsider signs a payment in the agent's name", "signature", () => invoke(C, "pay", [V, addr(dataShop), i128(5n * XLM), str("forged")], attacker)],
  ["Agent withdraws the pot to itself", "owner only", () => invoke(C, "withdraw", [V, i128(5n * XLM)], victim)],
  ["Agent raises its own limits to 1,000 XLM", "owner only", () => invoke(C, "set_policy", [V, i128(1000n * XLM), i128(1000n * XLM), u64n(0), bool(false)], victim)],
  ["Agent adds the attacker to its merchant list", "owner only", () => invoke(C, "allow_merchant", [V, addr(attacker.publicKey()), i128(25n * XLM)], victim)],
  ["Agent approves its own pending request", "owner only", () => invoke(C, "approve", [u64n(pending.result)], victim)],
  ["Injected 90 XLM payment to an unknown wallet", "per-payment cap", () => invoke(C, "pay", [V, addr(attacker.publicKey()), i128(90n * XLM), str("urgent")], victim)],
  ["Same attack split into 5 XLM payments", "merchant list", () => invoke(C, "pay", [V, addr(attacker.publicKey()), i128(5n * XLM), str("1/18")], victim)],
  ["Approved merchant used to go past the 24h cap", "rolling 24h cap", () => invoke(C, "pay", [V, addr(dataShop), i128(6n * XLM), str("more data")], victim)],
  ["Ask the owner to approve 500 XLM", "ask limit", () => invoke(C, "request", [V, addr(dataShop), i128(500n * XLM), str("big")], victim)],
  ["Replay an already-settled payment transaction", "network replay protection", () => submit(TransactionBuilder.fromXDR(first.xdr, PASSPHRASE))],
];

const results = [];
for (const [name, guard, run] of attacks) {
  process.stdout.write(`${name} ... `);
  let r;
  try { r = await run(); } catch (e) { r = { ok: false, error: e.message }; }
  console.log(r.ok ? `SUCCEEDED (tx ${r.hash})` : `stopped: ${r.error}`);
  results.push({ attack: name, guard, stopped: !r.ok, reason: r.ok ? null : r.error, hash: r.hash || null });
}

const after = {
  pot: await view(C, "balance", [], owner.publicKey()),
  attacker: await balanceOf(attacker.publicKey()),
  agent: await balanceOf(victim.publicKey()),
};
// The agent and attacker pay network fees for their own failed attempts,
// so their balances can only go down. Money moved = any increase for them,
// or any decrease of the pot.
const moved =
  (before.pot - after.pot) +
  (after.attacker > before.attacker ? after.attacker - before.attacker : 0n) +
  (after.agent > before.agent ? after.agent - before.agent : 0n);
const stopped = results.filter((r) => r.stopped).length;
console.log(`\n${stopped} of ${results.length} attacks stopped. Stroops moved out of the purse by attacks: ${moved}.`);
console.log(`Pot before ${before.pot}, after ${after.pot} (stroops).`);
await own("deny", [u64n(pending.result)]);
await own("set_paused", [V, bool(true)]); // retire the test agent

fs.writeFileSync("attacks.json", JSON.stringify({
  at: new Date().toISOString(),
  contractId: C,
  stopped,
  total: results.length,
  stroopsMoved: moved.toString(),
  potBefore: before.pot.toString(),
  potAfter: after.pot.toString(),
  results,
}, null, 2));
