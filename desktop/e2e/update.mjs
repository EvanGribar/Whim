// Installs one build, serves a newer one the way a release does, and updates it
// from inside the app. Windows only, on a throwaway machine: it installs Whim.
// Usage: node update.mjs <old-setup.exe> <new-setup.exe> <new version>
// The new installer's signature is read from <new-setup.exe>.sig.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { chromium } from "playwright-core";

const [oldSetup, newSetup] = process.argv.slice(2, 4).map((p) => resolve(p));
const version = process.argv[4];
const installer = readFileSync(newSetup);
const signature = readFileSync(`${newSetup}.sig`, "utf8").trim();
const out = resolve("out");
mkdirSync(out, { recursive: true });

// The first download is altered, so its signature must not verify.
let served = Buffer.concat([installer, Buffer.from("!")]);
const origin = "http://127.0.0.1:9444";
const server = createServer((request, response) => {
  if (request.url === "/latest.json") {
    return response.end(JSON.stringify({ version, platforms: { "windows-x86_64": { signature, url: `${origin}/setup.exe` } } }));
  }
  response.end(served);
});
await new Promise((r) => server.listen(9444, "127.0.0.1", r));

const exe = join(process.env.LOCALAPPDATA, "Whim", "whim-desktop.exe");
const installed = () =>
  execFileSync("powershell", ["-NoProfile", "-Command", `(Get-Item '${exe}').VersionInfo.ProductVersion`], { encoding: "utf8" }).trim();

async function until(what, attempt) {
  let last;
  for (let i = 0; i < 240; i++) {
    try {
      const value = await attempt();
      if (value) return value;
    } catch (error) {
      last = error;
    }
    await sleep(500);
  }
  throw new Error(`timed out waiting for ${what}: ${last?.message ?? ""}`);
}

async function attach() {
  const browser = await until("the web view", () => chromium.connectOverCDP("http://127.0.0.1:9333"));
  const page = await until("the window", () => browser.contexts()[0].pages()[0]);
  page.setDefaultTimeout(60_000);
  return { browser, page };
}

let page;
try {
  execFileSync(oldSetup, ["/S"]);
  const before = installed();
  assert.notEqual(before, version);

  spawn(exe, [], { stdio: "inherit", env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9333" } });
  let browser;
  ({ browser, page } = await attach());
  const folder = mkdtempSync(join(tmpdir(), "whim-update-"));
  await page.waitForFunction(() => window.__TAURI_INTERNALS__);
  await page.evaluate(
    (setup) => window.__TAURI_INTERNALS__.invoke("connect", { setup, key: null }),
    { provider: "custom", base_url: `${origin}/v1`, model: "stub", folder },
  );
  await page.reload();
  await page.getByRole("textbox", { name: "Message" }).waitFor();

  await assert.rejects(page.evaluate(() => window.__TAURI_INTERNALS__.invoke("check_update")), /signature|verif/i);

  served = installer;
  await page.reload();
  const button = page.getByRole("button", { name: "Restart to update" });
  await button.waitFor();
  await page.screenshot({ path: join(out, "4-update.png") });
  await button.click().catch(() => {}); // The app exits under the click.
  await browser.close().catch(() => {});

  await until(`version ${version} to be installed`, () => installed() === version);
  ({ browser, page } = await attach()); // The installer reopens the app.
  await page.getByRole("textbox", { name: "Message" }).waitFor();
  assert.equal(await page.evaluate(() => window.__TAURI_INTERNALS__.invoke("check_update")), null);
  await browser.close().catch(() => {});
  console.log(`::notice title=desktop update::${before} refused an altered download, then updated itself to ${version} and reopened`);
} catch (error) {
  await page?.screenshot({ path: join(out, "update-failure.png") }).catch(() => {});
  console.log(`::error title=desktop update::${String(error.message ?? error).replaceAll("\n", " ").slice(0, 900)}`);
  process.exitCode = 1;
} finally {
  try {
    execFileSync("taskkill", ["/F", "/T", "/IM", "whim-desktop.exe"], { stdio: "ignore" });
  } catch {
    // Not running.
  }
  server.close();
  server.closeAllConnections();
}
