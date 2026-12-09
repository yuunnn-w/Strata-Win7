// Load the chat and monitor pages in Chromium and fail on a JS error or a missing marker.
// The page's default language is Chinese, so the checks use the Chinese markers; one pass pins
// ?lang=en to prove the English text is still complete.
// Usage: node tools/web_smoke.js http://127.0.0.1:8099/
const { chromium } = require("playwright");

const visit = async (browser, url, label, markers, errors) => {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  page.on("pageerror", (e) => errors.push(`${label} pageerror: ${e.message}`));
  page.on("console", (m) => { if (m.type() === "error") errors.push(`${label} console: ${m.text()}`); });
  await page.goto(url, { waitUntil: "domcontentloaded", timeout: 20000 });
  await page.waitForTimeout(1500);
  const text = await page.evaluate(() => document.body.innerText || "");
  for (const re of markers) if (!re.test(text)) errors.push(`${label} is missing ${re}`);
  await page.close();
};

(async () => {
  const base = (process.argv[2] || "http://127.0.0.1:8099/").replace(/\/$/, "");
  const browser = await chromium.launch();
  const errors = [];
  await visit(browser, base + "/", "chat (default language)",
              [/运行在这台电脑上/, /新建对话/, /聊天设置/], errors);
  await visit(browser, base + "/?lang=en", "chat (en)",
              [/runs on this PC/, /New chat/, /Chat settings/], errors);
  await visit(browser, base + "/monitor.html", "monitor",
              [/请求/, /加载模型/], errors);
  await browser.close();
  if (errors.length) {
    console.error(errors.join("\n"));
    process.exit(1);
  }
  console.log("web smoke: ok");
})().catch((e) => { console.error("web smoke failed:", e.message); process.exit(1); });
