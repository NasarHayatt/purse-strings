/* Purse Strings dashboard: read-only view of a Purse Strings contract on Stellar testnet. */
(function () {
  const S = window.StellarSdk;
  const RPC = "https://soroban-testnet.stellar.org";
  const server = new S.rpc.Server(RPC);
  const PASS = S.Networks.TESTNET;
  const EXPERT = "https://stellar.expert/explorer/testnet";
  const $ = (id) => document.getElementById(id);
  const xlm = (v) => (Number(v) / 1e7).toLocaleString(undefined, { maximumFractionDigits: 2 }) + " XLM";
  const short = (a) => (a ? String(a).slice(0, 4) + "…" + String(a).slice(-4) : "");
  const names = {};

  async function view(contractId, method, args, source) {
    const acct = await server.getAccount(source);
    const tx = new S.TransactionBuilder(acct, { fee: S.BASE_FEE, networkPassphrase: PASS })
      .addOperation(new S.Contract(contractId).call(method, ...args))
      .setTimeout(30)
      .build();
    const sim = await server.simulateTransaction(tx);
    if (S.rpc.Api.isSimulationError(sim)) throw new Error(sim.error);
    return S.scValToNative(sim.result.retval);
  }

  function label(a) {
    return names[a] ? `${names[a]} (${short(a)})` : short(a);
  }

  async function load() {
    const cid = $("cid").value.trim();
    const agent = $("agent").value.trim();
    $("state").textContent = "Loading…";
    try {
      const owner = await view(cid, "owner", [], agent);
      names[owner] = "owner";
      names[agent] = "agent";
      const st = await view(cid, "status", [new S.Address(agent).toScVal()], agent);
      const pot = await view(cid, "balance", [], agent);
      const p = st.policy;
      $("spent").textContent = `${xlm(st.spent_today)} of ${xlm(p.daily)}`;
      $("fill").style.width = Math.min(100, (Number(st.spent_today) / Number(p.daily)) * 100) + "%";
      $("resets").textContent = `Oldest spending frees up ${new Date(Number(st.window_resets_at) * 1000).toLocaleString()}. Lifetime spent ${xlm(st.total_spent)}.`;
      $("pot").textContent = xlm(pot);
      $("policy").innerHTML = [
        ["Status", p.paused ? '<span class="bad">Paused</span>' : '<span class="good">Active</span>'],
        ["Per payment", xlm(p.per_payment)],
        ["Per 24 hours", xlm(p.daily)],
        ["Merchants", p.merchants_only ? "Approved list only" : "Any"],
        ["Expires", Number(p.expires_at) ? new Date(Number(p.expires_at) * 1000).toLocaleDateString() : "Never"],
      ].map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join("");
      await loadEvents(cid, agent);
      $("state").textContent = "Live from testnet";
      history.replaceState(null, "", `#contract=${cid}&agent=${agent}`);
    } catch (e) {
      $("state").textContent = "Could not load: " + e.message;
    }
  }

  async function loadEvents(cid, agent) {
    const latest = await server.getLatestLedger();
    const start = Math.max(1, latest.sequence - 17000); // about the last day
    const filters = [{ type: "contract", contractIds: [cid] }];
    // RPC scans a limited ledger range per request, so page forward with the cursor.
    const events = [];
    let res = await server.getEvents({ startLedger: start, filters, limit: 200 });
    for (let i = 0; i < 12; i++) {
      events.push(...res.events);
      const reached = Number(BigInt(res.cursor.split("-")[0]) >> 32n);
      if (reached >= res.latestLedger) break;
      res = await server.getEvents({ cursor: res.cursor, filters, limit: 200 });
    }
    // Every Purse Strings event carries the agent as its second topic.
    const mine = events.filter((ev) => ev.topic[1] && S.scValToNative(ev.topic[1]) === agent);
    const rows = mine.reverse().map((ev) => {
      const topics = ev.topic.map((t) => S.scValToNative(t));
      const data = S.scValToNative(ev.value);
      const kind = topics[0];
      let detail = "";
      if (kind === "paid") detail = `${xlm(data.amount)} to ${label(topics[2])} · "${data.memo}" · day total ${xlm(data.spent_today)}`;
      else if (kind === "policy") detail = data.paused ? "Agent paused" : `Limits ${xlm(data.per_payment)} per payment, ${xlm(data.daily)} per day${data.merchants_only ? ", approved merchants only" : ""}`;
      else if (kind === "paused") detail = data.paused ? "Agent paused by owner" : "Agent unpaused by owner";
      else if (kind === "ask_limit") detail = `Agent may ask for up to ${xlm(data.limit)}`;
      else if (kind === "requested") detail = `Request #${data.id}: ${xlm(data.amount)} to ${label(topics[2])} · "${data.memo}"`;
      else if (kind === "approved") detail = `Owner approved request #${data.id}: ${xlm(data.amount)} paid to ${label(topics[2])}`;
      else if (kind === "denied") detail = `Owner denied request #${data.id}`;
      else if (kind === "merchant") detail = Number(data.daily_cap) ? `Approved ${label(topics[2])} up to ${xlm(data.daily_cap)} per day` : `Removed ${label(topics[2])}`;
      else detail = JSON.stringify(data, (k, v) => (typeof v === "bigint" ? v.toString() : v));
      const when = new Date(ev.ledgerClosedAt).toLocaleTimeString();
      const tx = ev.txHash ? `<a href="${EXPERT}/tx/${ev.txHash}" target="_blank" rel="noopener">${short(ev.txHash)}</a>` : "";
      return `<tr><td>${when}</td><td><span class="tag ${kind}">${kind}</span></td><td>${detail}</td><td>${tx}</td></tr>`;
    });
    if (rows.length) {
      $("events").innerHTML = rows.join("");
      return;
    }
    $("events").innerHTML = await recordedRun();
  }

  // RPC keeps events for a limited time. Fall back to the recorded demo run,
  // whose transactions stay viewable on the explorer.
  async function recordedRun() {
    try {
      const cfg = await (await fetch("testnet.json")).json();
      const run = await (await fetch("last-run.json")).json();
      const link = (h) => (h ? `<a href="${EXPERT}/tx/${h}" target="_blank" rel="noopener">${short(h)}</a>` : "");
      const rows = [
        ...cfg.setupTransactions.map((s) => `<tr><td>setup</td><td><span class="tag policy">setup</span></td><td>${s.label}</td><td>${link(s.hash)}</td></tr>`),
        ...run.log.map((l) => {
          const who = l.step.startsWith("Owner") ? "owner" : "agent";
          const tag = !l.ok ? "blocked" : l.action === "pay" || l.action === "approve" ? "paid" : "policy";
          const word = l.ok ? (l.action === "pay" ? "paid" : l.action) : "refused";
          return `<tr><td>${who}</td><td><span class="tag ${tag}">${word}</span></td><td>${l.xlm ? l.xlm + " XLM · " : ""}${l.step}${l.ok ? "" : ` · <code>${l.error}</code>`}</td><td>${link(l.hash)}</td></tr>`;
        }),
      ];
      return `<tr><td colspan="4" class="muted">No events in the RPC window, showing the recorded demo run of ${new Date(run.at).toLocaleString()}.</td></tr>` + rows.join("");
    } catch (_) {
      return '<tr><td colspan="4" class="muted">No events in the last day.</td></tr>';
    }
  }

  async function init() {
    const hash = new URLSearchParams(location.hash.slice(1));
    let cfg = {};
    try { cfg = await (await fetch("testnet.json")).json(); } catch (_) { /* optional */ }
    if (cfg.merchants) {
      names[cfg.merchants.dataShop] = "data shop";
      names[cfg.merchants.apiShop] = "API shop";
    }
    if (cfg.attacker) names[cfg.attacker] = "attacker";
    $("cid").value = hash.get("contract") || cfg.contractId || "";
    $("agent").value = hash.get("agent") || cfg.agent || "";
    $("load").addEventListener("click", load);
    if ($("cid").value && $("agent").value) load();
    loadAttacks();
  }

  async function loadAttacks() {
    try {
      const a = await (await fetch("attacks.json")).json();
      $("attackSummary").textContent = `${a.stopped} of ${a.total} attacks stopped, ${a.stroopsMoved} stroops moved. Run ${new Date(a.at).toLocaleString()} against ${short(a.contractId)} on testnet.`;
      $("attacks").innerHTML = a.results.map((r) =>
        `<tr><td>${r.attack}</td><td>${r.guard}</td><td><span class="tag ${r.stopped ? "stopped" : "blocked"}">${r.stopped ? "stopped" : "got through"}</span></td><td><code>${r.reason || ""}</code>${r.hash ? ` <a href="${EXPERT}/tx/${r.hash}" target="_blank" rel="noopener">${short(r.hash)}</a>` : ""}</td></tr>`).join("");
    } catch (_) { $("attackSection").hidden = true; }
  }
  init();
})();
