// Drives the built app on Windows through WebView2's debugging port, against a
// stub model server: saved key, streamed reply, edit, approval, check and undo.
// Usage: node run.mjs <path to whim-desktop.exe>
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { chromium } from "playwright-core";

const exe = resolve(process.argv[2]);
const out = resolve("out");
mkdirSync(out, { recursive: true });
const project = mkdtempSync(join(tmpdir(), "whim-e2e-"));
writeFileSync(join(project, "greeting.txt"), "hello\n");

const authorizations = new Set();
const requests = [];
let answers = 0;
const call = (name, args) => ({ tool_calls: [{ index: 0, id: `call_${name}`, type: "function", function: { name, arguments: JSON.stringify(args) } }] });
const server = createServer((request, response) => {
  let body = "";
  request.on("data", (d) => (body += d));
  request.on("end", () => {
    if (request.url.endsWith("/models")) return response.end(JSON.stringify({ data: [{ id: "stub" }] }));
    // Questions about the server's limits are not part of the script.
    if (request.method === "GET") return response.writeHead(404).end();
    authorizations.add(request.headers.authorization);
    const asked = JSON.parse(body);
    requests.push(asked);
    const results = asked.messages.filter((m) => m.role === "tool").length;
    const delta =
      body.includes("Write a summary of this conversation") ? { content: "Changed the greeting." }
      : results === 0 ? call("write", { path: "greeting.txt", content: "hello from the app\n" })
      : results === 1 ? call("exec", { cmd: "echo checked" })
      : { content: "Finished by the stub." };
    if (delta.content === "Finished by the stub.") answers += 1;
    response.writeHead(200, { "content-type": "text/event-stream" });
    const send = (choice) => response.write(`data: ${JSON.stringify({ choices: [{ index: 0, ...choice }] })}\n\n`);
    send({ delta });
    send({ delta: {}, finish_reason: delta.tool_calls ? "tool_calls" : "stop" });
    response.end("data: [DONE]\n\n");
  });
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const url = `http://127.0.0.1:${server.address().port}/v1`;

const app = spawn(exe, [], {
  env: {
    ...process.env,
    WHIM_CONFIG: join(project, "no-config.json"),
    // Ignored on some machines; CI also sets the WebView2 policy to the same value.
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9333",
  },
  stdio: "inherit",
});
let exited;
app.on("exit", (code, signal) => (exited = `code ${code} signal ${signal}`));

// Says why the debugging port never opened: a dead app, or a flag the web view never got.
function diagnose() {
  const command = "Get-CimInstance Win32_Process -Filter \"name='msedgewebview2.exe'\" | ForEach-Object CommandLine | Where-Object { $_ -notmatch '--type=' }";
  const browser = execFileSync("powershell", ["-NoProfile", "-Command", command], { encoding: "utf8" });
  console.log(`::error title=desktop e2e state::app ${exited ?? "running"}; web view: ${browser.replaceAll(/\s+/g, " ").slice(0, 1500) || "not running"}`);
}

let browser;
let page;
try {
  for (let i = 0; !browser; i++) {
    try {
      browser = await chromium.connectOverCDP("http://127.0.0.1:9333");
    } catch (error) {
      if (i > 120 || exited) {
        diagnose();
        throw error;
      }
      await new Promise((r) => setTimeout(r, 500));
    }
  }
  page = browser.contexts()[0].pages()[0] ?? (await browser.contexts()[0].waitForEvent("page"));
  page.setDefaultTimeout(60_000);
  const problems = [];
  page.on("pageerror", (e) => problems.push(e.message));

  await page.getByText("Where should your model run?").waitFor();
  await page.screenshot({ path: join(out, "1-setup.png") });

  // The folder dialog is native, so connect the way the Start button does.
  await page.evaluate(
    ([setup, key]) => window.__TAURI_INTERNALS__.invoke("connect", { setup, key }),
    [{ provider: "custom", base_url: url, model: "stub", folder: project }, "e2e-secret-key"],
  );
  await page.reload();
  const message = page.getByRole("textbox", { name: "Message" });
  await message.fill("Change the greeting");
  await message.press("Enter");

  await page.getByText("Run this command?").waitFor();
  await page.screenshot({ path: join(out, "2-approval.png") });
  assert.equal(readFileSync(join(project, "greeting.txt"), "utf8"), "hello from the app\n");
  await page.getByRole("button", { name: "Allow once" }).click();
  await page.getByText("Unverified").waitFor();
  // The runtime asks once for a check after an edit, so there can be two answers,
  // and each must be shown exactly once.
  assert.equal(await page.getByText("Finished by the stub.", { exact: true }).count(), answers);
  await page.screenshot({ path: join(out, "3-done.png") });

  // A reopened session still has its diff and check result.
  await page.reload();
  await page.getByRole("button", { name: "Change the greeting" }).click();
  await page.getByRole("heading", { name: "Changes" }).waitFor();
  await page.getByText("hello from the app", { exact: true }).waitFor();
  await page.getByText("Unverified").waitFor();
  await page.screenshot({ path: join(out, "4-reopened.png") });

  await page.getByRole("button", { name: "Undo" }).click();
  await page.getByText(/^Undid greeting\.txt/).waitFor();
  assert.equal(readFileSync(join(project, "greeting.txt"), "utf8"), "hello\n");

  // An image, a check command and a reasoning effort go with the next task.
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z0AAAAQBAQDd8tY9AAAAAElFTkSuQmCC", "base64");
  await page.locator("input[type=file]").setInputFiles({ name: "shot.png", mimeType: "image/png", buffer: png });
  await page.getByRole("button", { name: "Check", exact: true }).click();
  await page.getByRole("textbox", { name: "Check command" }).fill("echo passing");
  await page.getByRole("textbox", { name: "Check command" }).press("Enter");
  await page.getByRole("button", { name: "Reasoning effort" }).click();
  await page.getByRole("menuitemradio", { name: "High", exact: true }).click();
  await message.fill("What is in this picture?");
  await message.press("Enter");
  await page.getByText(/^check passed/).waitFor();
  await page.getByRole("button", { name: "Send" }).waitFor();
  const sent = requests.at(-1);
  assert.equal(sent.reasoning_effort, "high");
  assert.ok(JSON.stringify(sent.messages).includes("data:image/png;base64,"));
  await page.screenshot({ path: join(out, "5-image-and-check.png") });

  await message.fill("/compact");
  await message.press("Enter");
  await page.getByText(/^Summarized the conversation/).waitFor();

  // The key came back from Windows Credential Manager, and is in no file.
  assert.deepEqual([...authorizations], ["Bearer e2e-secret-key"]);
  const saved = join(process.env.APPDATA, "dev.whim.desktop", "setup.json");
  assert.ok(existsSync(saved));
  assert.ok(!readFileSync(saved, "utf8").includes("e2e-secret-key"));
  assert.deepEqual(problems, []);
  console.log("::notice title=desktop e2e::setup, saved key, edit, approval, reopen, undo, image, check, effort and compact passed in the built app");
} catch (error) {
  await page?.screenshot({ path: join(out, "failure.png") }).catch(() => {});
  console.log(`::error title=desktop e2e::${String(error.message ?? error).replaceAll("\n", " ").slice(0, 900)}`);
  process.exitCode = 1;
} finally {
  await browser?.close().catch(() => {});
  app.kill();
  server.close();
}
