// Deploys Purse Strings to Stellar testnet and sets up a demo owner, agent and merchants.
// Usage: node setup.mjs [path/to/purse_strings.wasm]
// Writes public ids to testnet.json and demo secrets to .secrets.json (gitignored).
import fs from "node:fs";
import crypto from "node:crypto";
import {
  Asset,
  Address,
  Operation,
  TransactionBuilder,
  BASE_FEE,
  rpc,
  StrKey,
  xdr,
  scValToNative,
} from "@stellar/stellar-sdk";
import { server, PASSPHRASE, fund, keypair, invoke, addr, i128, u64, bool } from "./client.mjs";

const XLM = 10_000_000n; // stroops per XLM
const wasmPath = process.argv[2] || "../target/wasm32v1-none/release/purse_strings.wasm";

async function submitOp(op, signer) {
  const acct = await server.getAccount(signer.publicKey());
  const tx = new TransactionBuilder(acct, { fee: BASE_FEE, networkPassphrase: PASSPHRASE })
    .addOperation(op)
    .setTimeout(60)
    .build();
  const prepared = await server.prepareTransaction(tx);
  prepared.sign(signer);
  const sent = await server.sendTransaction(prepared);
  if (sent.status === "ERROR") throw new Error(JSON.stringify(sent.errorResult));
  for (let i = 0; i < 30; i++) {
    const got = await server.getTransaction(sent.hash);
    if (got.status === "SUCCESS") return { hash: sent.hash, got };
    if (got.status === "FAILED") throw new Error(`Failed: ${sent.hash}`);
    await new Promise((r) => setTimeout(r, 1000));
  }
  throw new Error("Timed out");
}

const owner = keypair();
const agent = keypair();
const dataShop = keypair();
const apiShop = keypair();
const attacker = keypair();
console.log("Funding demo accounts with Friendbot...");
for (const k of [owner, agent, dataShop, apiShop, attacker]) await fund(k.publicKey());

console.log("Uploading contract code...");
const wasm = fs.readFileSync(wasmPath);
const up = await submitOp(Operation.uploadContractWasm({ wasm }), owner);
const wasmHash = crypto.createHash("sha256").update(wasm).digest();

console.log("Creating contract instance...");
const salt = crypto.randomBytes(32);
const created = await submitOp(
  Operation.createCustomContract({ address: new Address(owner.publicKey()), wasmHash, salt }),
  owner,
);
const contractId = scValToNative(created.got.returnValue);
console.log("Contract:", contractId);

const xlmSac = Asset.native().contractId(PASSPHRASE);
const steps = [];
const step = async (label, method, args, signer) => {
  const r = await invoke(contractId, method, args, signer);
  if (!r.ok) throw new Error(`${label}: ${r.error}`);
  steps.push({ label, hash: r.hash });
  console.log(`${label}: ${r.hash}`);
};

await step("init", "init", [addr(owner.publicKey()), addr(xlmSac)], owner);
// Owner funds the allowance pot with 100 XLM through the native asset contract.
const r = await invoke(
  xlmSac,
  "transfer",
  [addr(owner.publicKey()), addr(contractId), i128(100n * XLM)],
  owner,
);
if (!r.ok) throw new Error(`fund contract: ${r.error}`);
steps.push({ label: "fund contract with 100 XLM", hash: r.hash });
console.log("fund contract:", r.hash);

// Agent may spend at most 10 XLM per payment, 25 XLM per day, approved merchants only.
const expires = Math.floor(Date.now() / 1000) + 90 * 86400;
await step("set_policy", "set_policy", [addr(agent.publicKey()), i128(10n * XLM), i128(25n * XLM), u64(expires), bool(true)], owner);
await step("set_ask_limit (agent may ask the owner for up to 60 XLM)", "set_ask_limit", [addr(agent.publicKey()), i128(60n * XLM)], owner);
await step("allow data shop", "allow_merchant", [addr(agent.publicKey()), addr(dataShop.publicKey()), i128(15n * XLM)], owner);
await step("allow api shop", "allow_merchant", [addr(agent.publicKey()), addr(apiShop.publicKey()), i128(20n * XLM)], owner);

const pub = {
  network: "testnet",
  contractId,
  wasmHash: wasmHash.toString("hex"),
  wasmUploadTx: up.hash,
  token: xlmSac,
  owner: owner.publicKey(),
  agent: agent.publicKey(),
  merchants: { dataShop: dataShop.publicKey(), apiShop: apiShop.publicKey() },
  attacker: attacker.publicKey(),
  setupTransactions: steps,
};
fs.writeFileSync("testnet.json", JSON.stringify(pub, null, 2));
fs.writeFileSync(
  ".secrets.json",
  JSON.stringify({ owner: owner.secret(), agent: agent.secret(), attacker: attacker.secret() }, null, 2),
);
console.log("Saved testnet.json (public) and .secrets.json (testnet-only demo keys).");
void rpc; void xdr;
