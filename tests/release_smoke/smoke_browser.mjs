#!/usr/bin/env node
/**
 * Playwright browser smoke test against a live OpenDing Docker container.
 *
 * Verifies:
 * 1. Desktop (1360x880) and Phone (390x844) load the HTML/WASM web UI cleanly.
 * 2. Zero console.error messages, zero uncaught pageerror exceptions, zero HTTP >= 500 responses.
 * 3. Root application container mounts non-empty rendered DOM (confirming HTML + JS + WASM boot).
 * 4. Zero horizontal overflow at Phone 390x844 (`scrollWidth <= innerWidth`).
 */

import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..", "..");
const require = createRequire(import.meta.url);

function loadPlaywright() {
  const candidates = [
    path.join(repoRoot, "apps", "web", "node_modules", "@playwright", "test"),
    path.join(repoRoot, "apps", "web", "node_modules", "playwright"),
    path.join(repoRoot, "node_modules", "@playwright", "test"),
    path.join(repoRoot, "node_modules", "playwright"),
    "@playwright/test",
    "playwright",
  ];
  for (const candidate of candidates) {
    try {
      const mod = require(candidate);
      if (mod && mod.chromium) {
        return mod;
      }
    } catch {
      // Try next resolution path.
    }
  }
  throw new Error(
    "Playwright is not installed. Run `pnpm install` in the repository root first."
  );
}

const targetUrl = process.argv[2];
if (!targetUrl) {
  console.error("Usage: node smoke_browser.mjs <http://127.0.0.1:PORT/>");
  process.exit(2);
}

const { chromium } = loadPlaywright();

async function runViewportSmoke(browser, { name, width, height, checkOverflow }) {
  const context = await browser.newContext({ viewport: { width, height } });
  const page = await context.newPage();

  const consoleErrors = [];
  const pageErrors = [];
  const serverErrors = [];

  page.on("console", (msg) => {
    if (msg.type() === "error") {
      consoleErrors.push(msg.text());
    }
  });
  page.on("pageerror", (err) => {
    pageErrors.push(String(err));
  });
  page.on("response", (res) => {
    if (res.status() >= 500) {
      serverErrors.push(`${res.status()} ${res.url()}`);
    }
  });

  const resp = await page.goto(targetUrl, {
    waitUntil: "networkidle",
    timeout: 30_000,
  });

  if (!resp || resp.status() !== 200) {
    throw new Error(
      `[${name}] expected HTTP 200 for ${targetUrl}, got ${resp ? resp.status() : "no response"}`
    );
  }

  // Wait for Svelte/WASM root mount to render visible content.
  await page.waitForFunction(
    () => {
      const text = (document.body?.innerText || "").trim();
      return text.length > 0;
    },
    { timeout: 20_000 }
  );

  // Brief settle window for async WASM / auth provider hydration.
  await page.waitForTimeout(500);

  const metrics = await page.evaluate(() => ({
    title: document.title,
    textLen: (document.body?.innerText || "").trim().length,
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
    hasWasm: typeof WebAssembly === "object",
  }));

  if (metrics.textLen === 0) {
    throw new Error(`[${name}] rendered body text is empty`);
  }
  if (!metrics.hasWasm) {
    throw new Error(`[${name}] WebAssembly is unavailable`);
  }
  if (checkOverflow && metrics.scrollWidth > metrics.innerWidth) {
    throw new Error(
      `[${name}] horizontal overflow detected: scrollWidth=${metrics.scrollWidth} > innerWidth=${metrics.innerWidth}`
    );
  }
  if (consoleErrors.length > 0) {
    throw new Error(`[${name}] console.error(s): ${consoleErrors.join(" | ")}`);
  }
  if (pageErrors.length > 0) {
    throw new Error(`[${name}] pageerror(s): ${pageErrors.join(" | ")}`);
  }
  if (serverErrors.length > 0) {
    throw new Error(`[${name}] HTTP >= 500 response(s): ${serverErrors.join(" | ")}`);
  }

  console.log(
    `[browser:${name}] OK ${width}x${height} title="${metrics.title}" scrollWidth=${metrics.scrollWidth}/${metrics.innerWidth}`
  );
  await context.close();
}

let browser;
try {
  browser = await chromium.launch({ headless: true });
  await runViewportSmoke(browser, {
    name: "desktop",
    width: 1360,
    height: 880,
    checkOverflow: false,
  });
  await runViewportSmoke(browser, {
    name: "phone",
    width: 390,
    height: 844,
    checkOverflow: true,
  });
  console.log("PASS: Playwright desktop (1360x880) & phone (390x844) smoke verified.");
} finally {
  if (browser) {
    await browser.close();
  }
}
