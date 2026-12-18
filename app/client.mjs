// Small client for the Purse Strings contract on Stellar testnet.
import {
  rpc,
  Contract,
  Keypair,
  Networks,
  TransactionBuilder,
  nativeToScVal,
  scValToNative,
  Address,
  BASE_FEE,
} from "@stellar/stellar-sdk";

export const RPC_URL = process.env.PURSE_RPC || "https://soroban-testnet.stellar.org";
export const PASSPHRASE = Networks.TESTNET;
export const server = new rpc.Server(RPC_URL);

const ERRORS = {
  1: "AlreadyInitialized",
  2: "NotInitialized",
  3: "UnknownAgent",
  4: "AgentPaused",
  5: "PolicyExpired",
  6: "OverPerPaymentLimit",
  7: "OverDailyLimit",
  8: "MerchantNotAllowed",
  9: "OverMerchantLimit",
  10: "InvalidAmount",
  11: "InvalidPolicy",
};

export function decodeError(text) {
  const m = /Error\(Contract, #(\d+)\)/.exec(String(text));
  return m ? ERRORS[Number(m[1])] || `Contract error ${m[1]}` : null;
}

export const addr = (a) => new Address(a).toScVal();
export const i128 = (n) => nativeToScVal(BigInt(n), { type: "i128" });
export const u64 = (n) => nativeToScVal(BigInt(n), { type: "u64" });
export const bool = (b) => nativeToScVal(Boolean(b), { type: "bool" });
export const str = (s) => nativeToScVal(String(s), { type: "string" });

/** Read-only call (simulation only, nothing is submitted). */
export async function view(contractId, method, args = [], source) {
  const acct = await server.getAccount(source);
  const tx = new TransactionBuilder(acct, { fee: BASE_FEE, networkPassphrase: PASSPHRASE })
    .addOperation(new Contract(contractId).call(method, ...args))
    .setTimeout(30)
    .build();
  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim)) {
    const name = decodeError(sim.error);
    throw new Error(name || sim.error);
  }
  return scValToNative(sim.result.retval);
}

/**
 * Signed call. Returns { ok, hash, result } or { ok:false, error }.
 * A call the contract rejects fails in simulation, so nothing is spent.
 */
export async function invoke(contractId, method, args, signer) {
  const acct = await server.getAccount(signer.publicKey());
  const tx = new TransactionBuilder(acct, { fee: BASE_FEE, networkPassphrase: PASSPHRASE })
    .addOperation(new Contract(contractId).call(method, ...args))
    .setTimeout(60)
    .build();
  const sim = await server.simulateTransaction(tx);
  if (rpc.Api.isSimulationError(sim)) {
    return { ok: false, error: decodeError(sim.error) || sim.error };
  }
  const prepared = rpc.assembleTransaction(tx, sim).build();
  prepared.sign(signer);
  const sent = await server.sendTransaction(prepared);
  if (sent.status === "ERROR") {
    return { ok: false, error: JSON.stringify(sent.errorResult) };
  }
  for (let i = 0; i < 30; i++) {
    const got = await server.getTransaction(sent.hash);
    if (got.status === "SUCCESS") {
      return {
        ok: true,
        hash: sent.hash,
        result: got.returnValue ? scValToNative(got.returnValue) : null,
      };
    }
    if (got.status === "FAILED") return { ok: false, hash: sent.hash, error: "Transaction failed" };
    await new Promise((r) => setTimeout(r, 1000));
  }
  return { ok: false, hash: sent.hash, error: "Timed out waiting for the transaction" };
}

export async function fund(publicKey) {
  const r = await fetch(`https://friendbot.stellar.org/?addr=${encodeURIComponent(publicKey)}`);
  if (!r.ok && r.status !== 400) throw new Error(`Friendbot failed: ${r.status}`);
}

export function keypair(secret) {
  return secret ? Keypair.fromSecret(secret) : Keypair.random();
}
