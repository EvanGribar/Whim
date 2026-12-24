// Launches a built shell repeatedly and reports startup time and memory.
// Windows only. Usage: node measure.mjs <name> <folder> <exe> <msix-size-mb>
import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, existsSync, readFileSync, readdirSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const [name, folder, exe, msix] = process.argv.slice(2);
const RUNS = 11;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const median = (xs) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];
const size = (p) => (statSync(p).isDirectory() ? readdirSync(p).reduce((n, f) => n + size(join(p, f)), 0) : statSync(p).size);

// Private working set of the process and everything it started (WebView2 and
// Chromium both use several processes).
function memory(pid) {
  const script = `
    $all = Get-CimInstance Win32_Process
    $ids = @(${pid}); $i = 0
    while ($i -lt $ids.Count) { $p = $ids[$i++]; $ids += @($all | Where-Object ParentProcessId -eq $p | ForEach-Object ProcessId) }
    $perf = Get-CimInstance Win32_PerfRawData_PerfProc_Process | Where-Object { $ids -contains $_.IDProcess }
    "{0} {1}" -f ($perf | Measure-Object WorkingSetPrivate -Sum).Sum, @($perf).Count`;
  const [bytes, count] = execFileSync("powershell", ["-NoProfile", "-Command", script]).toString().trim().split(" ");
  return { mb: Number(bytes) / 1048576, processes: Number(count) };
}

const starts = [];
const memories = [];
let processes = 0;
let elements = 0;
for (let run = 0; run < RUNS; run++) {
  const flag = join(tmpdir(), `whim-${name}-${run}`);
  rmSync(flag, { force: true });
  const began = performance.now();
  const child = spawn(resolve(folder, exe), [], { env: { ...process.env, WHIM_BENCH_FILE: flag }, stdio: "ignore" });
  while (!existsSync(flag) || !readFileSync(flag, "utf8")) {
    if (performance.now() - began > 60000 || child.exitCode !== null) throw new Error(`${name}: the page never reported ready`);
    await sleep(5);
  }
  starts.push(performance.now() - began);
  elements = Number(readFileSync(flag, "utf8"));
  await sleep(5000);
  const m = memory(child.pid);
  memories.push(m.mb);
  processes = m.processes;
  execFileSync("taskkill", ["/pid", String(child.pid), "/t", "/f"], { stdio: "ignore" });
  await sleep(2000);
}

const line =
  `${name}: installed ${(size(folder) / 1048576).toFixed(1)} MB, MSIX ${msix} MB, ` +
  `first start ${Math.round(starts[0])} ms, later starts median ${Math.round(median(starts.slice(1)))} ms ` +
  `(range ${Math.round(Math.min(...starts.slice(1)))}-${Math.round(Math.max(...starts.slice(1)))}), ` +
  `memory median ${median(memories).toFixed(0)} MB private in ${processes} processes, ${elements} elements rendered`;
console.log(line);
console.log(`::notice title=desktop-shell ${name}::${line}`);
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `- ${line}\n`);
