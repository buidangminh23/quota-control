import { parseResetStatus } from "../src/model/insights/resets";
import { upcomingReset, AWAITING_MS, UNTIMED_LIFETIME_MS } from "../src/model/insights/upcomingReset";
import { concerns, openBanked, parseClaudeResets, planFamily } from "../src/model/insights/claudeResets";

function limits(lines) {
  const result = [];
  for (const line of lines) {
    if (line.type === "progress" && line.limit > 0 && Number.isFinite(line.used)) {
      const label = { Session: "5 giờ", Weekly: "Tuần", Monthly: "Tháng" }[line.label] ?? line.label;
      const left = Math.max(0, Math.min(100, Math.round(100 * (1 - line.used / line.limit))));
      result.push({ label, left, unit: "%", at: Date.parse(line.resetsAt) || 0 });
    }
    if (line.type === "values" && ["Credits", "Rate Limit Resets"].includes(line.label)) {
      const count = line.values.find(v => v.kind === "count")?.number;
      if (Number.isFinite(count)) result.push({ label: line.label === "Credits" ? "Credit" : "Lượt reset", left: count, unit: "", at: 0 });
    }
  }
  const order = ["Tuần", "Fable", "5 giờ", "Credit", "Lượt reset"];
  return result.sort((a, b) => order.indexOf(a.label) - order.indexOf(b.label));
}

export function announcement(body, now) {
  const event = upcomingReset(parseResetStatus(body), now);
  if (event?.origin !== "scheduled") return;
  const t = event.timing;
  const at = t.kind === "exact" || t.kind === "day" ? t.at.getTime() : 0;
  const hideAt = at ? at + AWAITING_MS : t.kind === "window" ? t.ends.getTime() : event.announcedAt.getTime() + UNTIMED_LIFETIME_MS;
  return { at, estimated: t.kind === "day", hideAt };
}

export function project(settings, registry, cache, names, status, claude, now = new Date()) {
  const accounts = [];
  for (const brand of ["claude", "codex"]) {
    for (const name of names) {
      const matches = settings.enabledProviders.filter(id => {
        const card = registry.accounts[id];
        return card?.provider === brand && card.label?.split("@")[0].toLowerCase() === name;
      });
      if (matches.length > 1) throw Error("Ambiguous account");
      const reading = cache.snapshots[matches[0]];
      if (!reading || reading.providerID !== matches[0]) continue;
      const at = Date.parse(reading.refreshedAt);
      if (!at) continue;
      accounts.push({ brand, name, at, plan: reading.plan || "", limits: limits(reading.lines) });
    }
  }
  if (!accounts.length) throw Error("No matching readings");
  const plans = accounts.filter(a => a.brand === "claude").map(a => planFamily(a.plan));
  const banked = openBanked(parseClaudeResets(claude)?.resets ?? [], now)
    .find(r => !settings.usedBankedResets?.includes(r.id) && concerns(r, plans));
  return { at: Math.min(...accounts.map(a => a.at)), accounts, free: announcement(status, now), banked: banked?.usableUntil.getTime() };
}
