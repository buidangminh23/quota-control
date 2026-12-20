import { readFileSync } from "node:fs";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { project } from "./snapshot.mjs";

const read = path => JSON.parse(readFileSync(path, "utf8"));
const root = join(process.env.APPDATA, "UsageControl");
const local = join(process.env.LOCALAPPDATA, "UsageControl");
const config = read(join(local, "tablet.json"));
const adb = (...args) => execFileSync(config.adb, args, { windowsHide: true, encoding: "utf8", timeout: 8000 }).trim();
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
  const endpoints = adb("devices").split(/\r?\n/).filter(line => /\sdevice$/.test(line)).map(line => line.split(/\s/)[0]);
  const target = endpoints.find(id => id === config.serial || id.startsWith("adb-" + config.serial + "-") || id === config.address);
  if (!target) process.exit(0);
  const shell = (...args) => adb("-s", target, "shell", ...args);
  if (shell("getprop", "ro.serialno") !== config.serial) throw Error("Different tablet");
  const body = Buffer.from(JSON.stringify(data)).toString("base64url");
  const result = shell("content", "call", "--user", "0", "--uri", "content://com.minhspark.quota.snapshot", "--method", "publish", "--arg", body);
  if (!result.includes("accepted=" + data.at)) throw Error("Tablet did not accept readings");
  console.log(result);
}
