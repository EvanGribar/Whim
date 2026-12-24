const { app, BrowserWindow } = require("electron");
const fs = require("node:fs");
const path = require("node:path");

app.whenReady().then(() => {
  const win = new BrowserWindow({ width: 1600, height: 900, autoHideMenuBar: true });
  win.webContents.once("did-finish-load", async () => {
    const out = process.env.WHIM_BENCH_FILE;
    if (!out) return;
    const script = fs.readFileSync(path.join(__dirname, "ready.js"), "utf8");
    fs.writeFileSync(out, String(await win.webContents.executeJavaScript(script)));
  });
  win.loadFile(path.join(__dirname, "ui", "index.html"));
});
app.on("window-all-closed", () => app.quit());
