import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { project } from "./snapshot.mjs";
import { deliver } from "./transport.mjs";

const read = path => JSON.parse(readFileSync(path, "utf8"));
const root = join(process.env.APPDATA, "UsageControl");
const local = join(process.env.LOCALAPPDATA, "UsageControl");
const config = read(join(local, "tablet.json"));
const run = (file, args) => execFileSync(file, args, { windowsHide: true, encoding: "utf8", timeout: 5000, stdio: "pipe" }).trim();
const adb = (...args) => run(config.adb, args);
const whois = ip => JSON.parse(run(config.tailscale.cli, ["whois", "--json", ip])).Node;
const feed = name => {
  try { return read(join(root, "feeds", name + ".json")).body; }
  catch { return null; }
};
const data = project(
  read(join(root, "settings.json")), read(join(root, "accounts", "registry.json")),
  read(join(local, "Cache", "provider-snapshots.v1.json")), config.names,
  feed("codex-reset-status"), feed("claude-resets")
);
if (data.accounts.length !== config.count) throw Error("Incomplete account set");
if (process.argv.includes("--preview")) {
  console.log(JSON.stringify(data));
} else {
  const receipt = deliver(config, data, adb, whois, process.argv.includes("--tailscale-only"));
  writeFileSync(join(local, "tablet-delivery.json"), JSON.stringify({ deliveredAt: new Date(), ...receipt }));
  console.log(receipt);
}
