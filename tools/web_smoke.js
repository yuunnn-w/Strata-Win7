// Load the chat and monitor pages in Chromium and fail on a JS error or a missing marker.
// Usage: node tools/web_smoke.js http://127.0.0.1:8099/
const { chromium } = require("playwright");

(async () => {
  const base = (process.argv[2] || "http://127.0.0.1:8099/").replace(/\/$/, "");
  const browser = await chromium.launch();
  const errors = [];
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  page.on("pageerror", (e) => errors.push("chat pageerror: " + e.message));
  page.on("console", (m) => { if (m.type() === "error") errors.push("chat console: " + m.text()); });
  await page.goto(base + "/", { waitUntil: "domcontentloaded", timeout: 20000 });
  await page.waitForTimeout(1500);
  const model = await page.evaluate(() => document.getElementById("chat-empty-sub")?.textContent || "");
  if (!/runs on this PC/.test(model)) errors.push("chat page did not fill the model line: " + model);

  const monitor = await browser.newPage();
  monitor.on("pageerror", (e) => errors.push("monitor pageerror: " + e.message));
  await monitor.goto(base + "/monitor.html", { waitUntil: "domcontentloaded", timeout: 20000 });
  await monitor.waitForTimeout(1500);
  const loaded = await monitor.evaluate(() => document.body.innerText.includes("Requests"));
  if (!loaded) errors.push("monitor page did not render");

  await browser.close();
  if (errors.length) {
    console.error(errors.join("\n"));
    process.exit(1);
  }
  console.log("web smoke: ok");
})().catch((e) => { console.error("web smoke failed:", e.message); process.exit(1); });
