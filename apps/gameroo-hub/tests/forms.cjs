// Run after cargo build -p gameroo-hub with Playwright and Chromium installed.
// node --test apps/gameroo-hub/tests/forms.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { chromium } = require("playwright");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const { randomBytes } = require("node:crypto");
const { mkdtempSync, writeFileSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { resolve, join } = require("node:path");
const { createServer } = require("node:net");

// Use a fresh loopback hub. No production users, files, payments or mail.
async function localHub(t) {
  const host = "127.0.0.1";
  const probe = createServer().listen(0, host);
  await once(probe, "listening");
  const bind = host + ":" + probe.address().port;
  probe.close();
  const dir = mkdtempSync(join(tmpdir(), "hub-forms-"));
  const config = join(dir, "hub.toml");
  writeFileSync(config, `bind = "${bind}"
release_key = "${randomBytes(32).toString("hex")}"
admin_token_sha256 = "${randomBytes(32).toString("hex")}"
[addons]
public_url = "https://addons.example"
reserve_gib = 0
`);
  const target = process.env.CARGO_TARGET_DIR || resolve(__dirname, "../../../target");
  const hub = spawn(join(target, "debug", "gameroo-hub"), ["serve", "--config", config], { windowsHide: true, stdio: "inherit" });
  t.after(async () => {
    if (hub.exitCode === null && hub.kill()) await once(hub, "exit");
    if (dir.startsWith(join(tmpdir(), "hub-forms-"))) rmSync(dir, { recursive: true, maxRetries: 3 });
  });
  const base = "http://" + bind;
  for (let i = 0; i < 60 && hub.exitCode === null; i++) {
    if (await fetch(base).then(r => r.ok, () => false)) return base;
    await new Promise(done => setTimeout(done, 100));
  }
  throw new Error("The test hub did not start");
}

test("create a draft, add media, submit a ZIP and retain edited details", async t => {
  const base = await localHub(t);
  const browser = await chromium.launch();
  t.after(() => browser.close());
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  const click = name => page.getByRole("button", { name, exact: true }).click();
  const field = key => page.locator("main [name=" + key + "]");

  await page.goto(base);
  await page.locator("#tab-create").click();
  await page.locator("#create .peek").first().click();
  assert.equal(await page.locator("#create .peek").first().getAttribute("aria-pressed"), "true");
  await page.goto(base + "/addons#/signin/new");
  await page.locator("[name=display_name]").fill("Creator");
  await field("email").fill("creator@example.com");
  await field("password").fill(randomBytes(16).toString("hex"));
  await click("Create account");
  await page.getByText("Sign out", { exact: true }).waitFor();
  await page.goto(base + "/addons#/edit/new");
  await click("Save draft and continue");
  assert.equal(await page.locator("[aria-invalid=true]").count(), 2);
  await field("title").fill("Practice timer");
  await field("category").selectOption("script");
  await field("summary").fill("A private countdown for practice.");
  assert.equal(await page.locator(".listing-preview h3").textContent(), "Practice timer");
  await click("Save draft and continue");
  await page.getByLabel("Cover image").waitFor();
  await click("Details");
  await field("title").fill("Personal timer");
  await click("Pictures");
  const image = await page.screenshot();
  await page.getByLabel("New screenshot").setInputFiles({ name: "test.png", mimeType: "image/png", buffer: image });
  await page.locator(".selection canvas").waitFor();
  await click("Add screenshot");
  await page.getByText("Screenshots (1 of 5)").waitFor();
  await click("Versions");
  const zip = Buffer.concat([Buffer.from("PK\x05\x06"), Buffer.alloc(18)]);
  await page.getByLabel("Addon ZIP").setInputFiles({ name: "test.zip", mimeType: "application/zip", buffer: zip });
  await click("Upload for review");
  await page.getByText("Waiting for review").first().waitFor();
  for (const width of [320, 390, 768, 1280]) {
    await page.setViewportSize({ width, height: 850 });
    for (const name of ["Versions", "Pictures", "Details"]) {
      await click(name);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), width, name);
    }
  }
  assert.equal(await field("title").inputValue(), "Personal timer");
  await click("Save changes");
  await page.getByText("Changes saved").waitFor();
  await page.reload();
  assert.equal(await field("title").inputValue(), "Personal timer");
  assert.deepEqual(errors, []);
});
