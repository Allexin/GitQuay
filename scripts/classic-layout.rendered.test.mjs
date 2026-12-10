// @vitest-environment node
import { spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

const VIEWPORT = { width: 1280, height: 820 };

function findChromiumExecutable() {
  const candidates =
    process.platform === "win32"
      ? [
          process.env.CHROME_PATH,
          "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
          "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
          "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
          "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
        ]
      : process.platform === "darwin"
        ? [
            process.env.CHROME_PATH,
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
          ]
        : [
            process.env.CHROME_PATH,
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/google-chrome",
            "/usr/bin/microsoft-edge",
          ];

  for (const candidate of candidates) {
    if (candidate && fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return null;
}

async function getFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      server.close(() => resolve(port));
    });
  });
}

async function waitForHttpOk(url, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  let lastErr = null;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(url);
      if (res.ok) return res;
    } catch (err) {
      lastErr = err;
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Timed out waiting for ${url}: ${String(lastErr)}`);
}

async function pollUntil(readValue, predicate, timeoutMs = 2000, intervalMs = 40) {
  const deadline = Date.now() + timeoutMs;
  let lastValue = await readValue();
  while (!predicate(lastValue) && Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, intervalMs));
    lastValue = await readValue();
  }
  return lastValue;
}

class CdpClient {
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    ws.addEventListener("message", (event) => {
      const msg = JSON.parse(String(event.data));
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) {
          reject(new Error(msg.error.message || JSON.stringify(msg.error)));
        } else {
          resolve(msg.result);
        }
      }
    });
  }

  static async connect(wsUrl) {
    const ws = new WebSocket(wsUrl);
    await new Promise((resolve, reject) => {
      ws.addEventListener("open", () => resolve(), { once: true });
      ws.addEventListener("error", (err) => reject(err), { once: true });
    });
    return new CdpClient(ws);
  }

  send(method, params = {}) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  async evalJson(expression) {
    const res = await this.send("Runtime.evaluate", {
      expression: `(async () => JSON.stringify(await (async () => { ${expression} })()))()`,
      returnByValue: true,
      awaitPromise: true,
    });
    if (res.exceptionDetails) {
      throw new Error(
        `Browser eval failed: ${res.exceptionDetails.text ?? JSON.stringify(res.exceptionDetails)}`,
      );
    }
    return res.result?.value ? JSON.parse(res.result.value) : null;
  }

  async waitForSelector(selector, timeoutMs = 45000) {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      const found = await this.evalJson(`return Boolean(document.querySelector(${JSON.stringify(selector)}));`);
      if (found) return;
      await new Promise((r) => setTimeout(r, 80));
    }
    throw new Error(`Timed out waiting for selector: ${selector}`);
  }

  async navigateAndReady(url, readySelectors) {
    const selectors = Array.isArray(readySelectors) ? readySelectors : [readySelectors];
    await this.send("Page.navigate", { url });
    for (const selector of selectors) {
      await this.waitForSelector(selector);
    }
    // Let fonts & layout settle without stalling on throttled headless rAF
    await this.evalJson(`
      return new Promise((resolve) => {
        const done = () => setTimeout(() => resolve(true), 60);
        if (document.fonts && document.fonts.ready) {
          Promise.race([document.fonts.ready, new Promise((r) => setTimeout(r, 500))]).then(done, done);
        } else {
          done();
        }
      });
    `);
  }

  close() {
    try {
      this.ws.close();
    } catch {
      // ignore close errors
    }
  }
}

async function terminateProcess(proc) {
  if (!proc || proc.exitCode !== null || !proc.pid) return;
  try {
    if (process.platform === "win32") {
      await new Promise((resolve) => {
        const killer = spawn("taskkill", ["/PID", String(proc.pid), "/T", "/F"], {
          stdio: "ignore",
          windowsHide: true,
        });
        killer.on("close", () => resolve());
        killer.on("error", () => resolve());
      });
    } else {
      proc.kill("SIGKILL");
    }
  } catch {
    // ignore cleanup failures
  }
}

const chromiumExe = findChromiumExecutable();

describe.runIf(Boolean(chromiumExe))("Classic Layout rendered 1280x820 browser verification", () => {
  let viteProc = null;
  let browserProc = null;
  let userDataDir = null;
  let baseUrl = "";
  let cdp = null;

  beforeAll(async () => {
    const vitePort = await getFreePort();
    const cdpPort = await getFreePort();
    baseUrl = `http://127.0.0.1:${vitePort}`;

    const viteBin = path.resolve(process.cwd(), "node_modules", "vite", "bin", "vite.js");
    viteProc = spawn(
      process.execPath,
      [viteBin, "--host", "127.0.0.1", "--port", String(vitePort), "--strictPort"],
      {
        cwd: process.cwd(),
        stdio: "ignore",
        windowsHide: true,
      },
    );

    await waitForHttpOk(baseUrl);

    userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), "gitquay-cdp-"));
    browserProc = spawn(
      chromiumExe,
      [
        "--headless=new",
        "--disable-gpu",
        "--no-first-run",
        "--no-default-browser-check",
        "--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4",
        `--remote-debugging-port=${cdpPort}`,
        `--user-data-dir=${userDataDir}`,
        `--window-size=${VIEWPORT.width},${VIEWPORT.height}`,
        "about:blank",
      ],
      {
        stdio: "ignore",
        windowsHide: true,
      },
    );

    const targetsRes = await waitForHttpOk(`http://127.0.0.1:${cdpPort}/json/list`);
    const targets = await targetsRes.json();
    const pageTarget = targets.find((item) => item.type === "page" && item.webSocketDebuggerUrl);
    if (!pageTarget) {
      throw new Error(`No CDP page target found: ${JSON.stringify(targets)}`);
    }

    cdp = await CdpClient.connect(pageTarget.webSocketDebuggerUrl);
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Page.bringToFront");
    await cdp.send("Emulation.setFocusEmulationEnabled", { enabled: true });
    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width: VIEWPORT.width,
      height: VIEWPORT.height,
      deviceScaleFactor: 1,
      mobile: false,
    });
  }, 45000);

  afterAll(async () => {
    cdp?.close();
    await terminateProcess(browserProc);
    await terminateProcess(viteProc);
    if (userDataDir) {
      try {
        fs.rmSync(userDataDir, { recursive: true, force: true });
      } catch {
        // Windows file handle delay is harmless for temp dir
      }
    }
  }, 15000);

  it("renders Classic Unreal EN at 1280x820 with visible LFS rows, visible footer, compact rows, adjacent icon buttons, and hover/focus Switch reveal", async () => {
    await cdp.navigateAndReady(`${baseUrl}/?demo=classic-unreal&lang=en`, [
      '[data-testid="classic-lfs-locks"]',
      '[data-testid="branch-row-local-main"]',
    ]);

    const layoutMetrics = await cdp.evalJson(`
      const root = document.querySelector('[data-testid="classic-layout"]');
      const pathBar = document.querySelector('[data-testid="classic-project-path-bar"]');
      const toolbar = document.querySelector('[data-testid="classic-project-toolbar"]');
      const toolbarBtns = Array.from(toolbar.querySelectorAll('button'));
      const pane = document.querySelector('[data-testid="classic-project-pane"]');
      const lfsSection = document.querySelector('[data-testid="classic-lfs-locks"]');
      const lfsRows = Array.from(lfsSection.querySelectorAll('li'));
      const footer = document.querySelector('[data-testid="operation-drawer"]');
      const versionPill = document.querySelector('[data-testid="status-bar-version-indicator"]');
      const remoteText = document.querySelector('[data-testid="dashboard-remote-url"]');
      const remoteCopy = document.querySelector('[data-testid="classic-meta-copy-remote"]');
      const branchText = document.querySelector('[data-testid="dashboard-branch-name"]');
      const branchCopy = document.querySelector('[data-testid="classic-meta-copy-branch"]');
      const switchMeta = document.querySelector('[data-testid="classic-meta-switch-branch-btn"]');
      const branchRows = Array.from(document.querySelectorAll('[data-testid^="branch-row-"]'));

      return {
        rootRect: root.getBoundingClientRect().toJSON(),
        docOverflowX: document.documentElement.scrollWidth > window.innerWidth,
        docOverflowY: document.documentElement.scrollHeight > window.innerHeight,
        pathBarRect: pathBar.getBoundingClientRect().toJSON(),
        toolbarRect: toolbar.getBoundingClientRect().toJSON(),
        toolbarBtnHeights: toolbarBtns.map((b) => Math.round(b.getBoundingClientRect().height)),
        paneRect: pane.getBoundingClientRect().toJSON(),
        paneScrollTop: pane.scrollTop,
        paneNeedsScroll: pane.scrollHeight > pane.clientHeight + 1,
        lfsRect: lfsSection.getBoundingClientRect().toJSON(),
        lfsRowRects: lfsRows.map((li) => li.getBoundingClientRect().toJSON()),
        footerRect: footer.getBoundingClientRect().toJSON(),
        versionPillRect: versionPill.getBoundingClientRect().toJSON(),
        remoteCopyGap: remoteCopy.getBoundingClientRect().left - remoteText.getBoundingClientRect().right,
        branchCopyGap: branchCopy.getBoundingClientRect().left - branchText.getBoundingClientRect().right,
        switchMetaRightGap: pane.getBoundingClientRect().right - switchMeta.getBoundingClientRect().right,
        branchRowHeights: branchRows.map((li) => Math.round(li.getBoundingClientRect().height)),
        myTasksExpanded: document.querySelector('[data-testid="branch-section-my-tasks"] button').getAttribute("aria-expanded"),
        remotesExpanded: document.querySelector('[data-testid="branch-section-remotes"] button').getAttribute("aria-expanded"),
      };
    `);

    // Root fills 1280x820 edge-to-edge with zero page overflow
    expect(layoutMetrics.rootRect.width).toBe(VIEWPORT.width);
    expect(layoutMetrics.rootRect.height).toBe(VIEWPORT.height);
    expect(layoutMetrics.docOverflowX).toBe(false);
    expect(layoutMetrics.docOverflowY).toBe(false);

    // Path bar and project toolbar are separate stacked rows; toolbar buttons are 34-38px tall
    expect(layoutMetrics.toolbarRect.top).toBeGreaterThanOrEqual(layoutMetrics.pathBarRect.bottom - 1);
    for (const h of layoutMetrics.toolbarBtnHeights) {
      expect(h).toBeGreaterThanOrEqual(34);
      expect(h).toBeLessThanOrEqual(38);
    }

    // Inline Copy icons sit directly adjacent to URL & Branch text (not far right); Switch stays right-aligned
    expect(layoutMetrics.remoteCopyGap).toBeGreaterThanOrEqual(0);
    expect(layoutMetrics.remoteCopyGap).toBeLessThanOrEqual(16);
    expect(layoutMetrics.branchCopyGap).toBeGreaterThanOrEqual(0);
    expect(layoutMetrics.branchCopyGap).toBeLessThanOrEqual(16);
    expect(layoutMetrics.switchMetaRightGap).toBeLessThan(120);

    // Compact branch rows are 24-26px tall
    expect(layoutMetrics.branchRowHeights.length).toBeGreaterThan(0);
    expect(layoutMetrics.myTasksExpanded).toBe("true");
    expect(layoutMetrics.remotesExpanded).toBe("false");
    for (const h of layoutMetrics.branchRowHeights) {
      expect(h).toBeGreaterThanOrEqual(24);
      expect(h).toBeLessThanOrEqual(26);
    }

    // GIT LFS LOCKS AND every lock row fit cleanly above the fold at 1280x820 without scrolling
    expect(layoutMetrics.paneScrollTop).toBe(0);
    expect(layoutMetrics.paneNeedsScroll).toBe(false);
    expect(layoutMetrics.lfsRowRects.length).toBe(2);
    for (const rowRect of layoutMetrics.lfsRowRects) {
      expect(rowRect.height).toBeGreaterThan(10);
      expect(rowRect.bottom).toBeLessThanOrEqual(layoutMetrics.paneRect.bottom + 1);
      expect(rowRect.bottom).toBeLessThanOrEqual(VIEWPORT.height);
    }

    // Footer & update pill are completely visible inside 820px viewport (zero clipping)
    expect(layoutMetrics.footerRect.bottom).toBeLessThanOrEqual(VIEWPORT.height);
    expect(layoutMetrics.footerRect.top).toBeGreaterThan(0);
    expect(layoutMetrics.versionPillRect.bottom).toBeLessThanOrEqual(VIEWPORT.height);
    expect(layoutMetrics.versionPillRect.right).toBeLessThanOrEqual(VIEWPORT.width);

    // Non-current branch Switch button: hidden when idle -> revealed & clickable on hover AND keyboard focus
    const idleSwitch = await cdp.evalJson(`
      const row = document.querySelector('[data-testid="branch-row-local-main"]');
      const btn = document.querySelector('[data-testid="branch-switch-btn-local-main"]');
      const cs = getComputedStyle(btn);
      return {
        opacity: cs.opacity,
        pointerEvents: cs.pointerEvents,
        rowRect: row.getBoundingClientRect().toJSON(),
        btnRect: btn.getBoundingClientRect().toJSON(),
      };
    `);
    expect(idleSwitch.opacity).toBe("0");
    expect(idleSwitch.pointerEvents).toBe("none");

    // Verify the Switch button's group-hover opacity and pointer-events rules are not wrapped in a hover media query
    // (the Blink launch flags force hover: hover, so this independently guards desktop WebViews on hover: none hosts).
    const switchHoverRules = await cdp.evalJson(`
      const btn = document.querySelector('[data-testid="branch-switch-btn-local-main"]');
      const groupHoverSelectors = Array.from(btn.classList)
        .filter((cls) => cls.startsWith("group-hover:"))
        .map((cls) => "." + CSS.escape(cls));
      const opacityRules = [];
      const pointerEventsRules = [];
      const hoverMediaPattern = /\\b(?:any-)?hover\\s*:/i;

      function walkRules(ruleList, ancestorSelectors, inHoverMedia) {
        for (const rule of Array.from(ruleList || [])) {
          const isMedia = rule.type === CSSRule.MEDIA_RULE;
          const mediaText = isMedia ? (rule.conditionText || rule.media?.mediaText || "") : "";
          const nextInHoverMedia = inHoverMedia || (isMedia && hoverMediaPattern.test(mediaText));
          const nextSelectors =
            typeof rule.selectorText === "string"
              ? [...ancestorSelectors, rule.selectorText]
              : ancestorSelectors;

          if (rule.style) {
            const matchesGroupHover = groupHoverSelectors.some((sel) =>
              nextSelectors.some((s) => s.includes(sel)),
            );
            if (matchesGroupHover) {
              const opacityVal = rule.style.getPropertyValue("opacity").trim();
              if (opacityVal) {
                opacityRules.push({
                  value: opacityVal,
                  inHoverMedia: nextInHoverMedia,
                  selectors: nextSelectors,
                });
              }
              const pointerEventsVal = rule.style.getPropertyValue("pointer-events").trim();
              if (pointerEventsVal) {
                pointerEventsRules.push({
                  value: pointerEventsVal,
                  inHoverMedia: nextInHoverMedia,
                  selectors: nextSelectors,
                });
              }
            }
          }

          if (rule.cssRules && rule.cssRules.length > 0) {
            walkRules(rule.cssRules, nextSelectors, nextInHoverMedia);
          }
        }
      }

      for (const sheet of Array.from(document.styleSheets)) {
        try {
          walkRules(sheet.cssRules, [], false);
        } catch {
          // ignore cross-origin stylesheets
        }
      }

      return { groupHoverSelectors, opacityRules, pointerEventsRules };
    `);
    expect(switchHoverRules.opacityRules.length).toBeGreaterThan(0);
    expect(switchHoverRules.opacityRules.every((rule) => !rule.inHoverMedia)).toBe(true);
    expect(switchHoverRules.pointerEventsRules.length).toBeGreaterThan(0);
    expect(switchHoverRules.pointerEventsRules.every((rule) => !rule.inHoverMedia)).toBe(true);

    // 1. Real pointer hover over the branch row reveals Switch and enables pointer events
    await cdp.send("Input.dispatchMouseEvent", {
      type: "mouseMoved",
      x: Math.round(idleSwitch.rowRect.left + 20),
      y: Math.round(idleSwitch.rowRect.top + idleSwitch.rowRect.height / 2),
    });

    const readHoveredSwitch = () =>
      cdp.evalJson(`
        const btn = document.querySelector('[data-testid="branch-switch-btn-local-main"]');
        const cs = getComputedStyle(btn);
        const rect = btn.getBoundingClientRect();
        const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
        return {
          opacity: cs.opacity,
          pointerEvents: cs.pointerEvents,
          isHitTarget: hit === btn || btn.contains(hit),
          rect: rect.toJSON(),
        };
      `);

    const hoveredSwitch = await pollUntil(
      readHoveredSwitch,
      (state) => state.opacity === "1" && state.pointerEvents === "auto" && state.isHitTarget,
    );
    expect(hoveredSwitch.opacity).toBe("1");
    expect(hoveredSwitch.pointerEvents).toBe("auto");
    expect(hoveredSwitch.isHitTarget).toBe(true);

    // Move mouse away so hover clears -> back to hidden
    await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 10, y: 10 });

    const readSwitchStyle = () =>
      cdp.evalJson(`
        const btn = document.querySelector('[data-testid="branch-switch-btn-local-main"]');
        const cs = getComputedStyle(btn);
        return { opacity: cs.opacity, pointerEvents: cs.pointerEvents };
      `);

    const clearedSwitch = await pollUntil(
      readSwitchStyle,
      (state) => state.opacity === "0" && state.pointerEvents === "none",
    );
    expect(clearedSwitch.opacity).toBe("0");
    expect(clearedSwitch.pointerEvents).toBe("none");

    // 2. Keyboard focus inside the branch row (:focus-within) also reveals Switch and enables pointer events
    await cdp.evalJson(`
      const row = document.querySelector('[data-testid="branch-row-local-main"]');
      const primaryBtn = row.querySelector('button');
      primaryBtn.focus();
      return true;
    `);

    const focusedSwitch = await pollUntil(
      readSwitchStyle,
      (state) => state.opacity === "1" && state.pointerEvents === "auto",
    );
    expect(focusedSwitch.opacity).toBe("1");
    expect(focusedSwitch.pointerEvents).toBe("auto");

    // Clicking the Switch button via real pointer coordinates triggers branch switch feedback banner
    await cdp.send("Input.dispatchMouseEvent", {
      type: "mousePressed",
      button: "left",
      clickCount: 1,
      x: Math.round(hoveredSwitch.rect.left + hoveredSwitch.rect.width / 2),
      y: Math.round(hoveredSwitch.rect.top + hoveredSwitch.rect.height / 2),
    });
    await cdp.send("Input.dispatchMouseEvent", {
      type: "mouseReleased",
      button: "left",
      clickCount: 1,
      x: Math.round(hoveredSwitch.rect.left + hoveredSwitch.rect.width / 2),
      y: Math.round(hoveredSwitch.rect.top + hoveredSwitch.rect.height / 2),
    });

    const switchedBanner = await pollUntil(
      () =>
        cdp.evalJson(`
          const slot = document.querySelector('[data-testid="classic-branch-tree-slot"]');
          return slot ? slot.textContent : "";
        `),
      (text) => typeof text === "string" && text.includes("Switched to branch 'main'"),
    );
    expect(switchedBanner).toContain("Switched to branch 'main'");
  }, 60000);

  it("keeps the dirty Russian Send action label and badge completely readable without truncation and keeps LFS rows above the fold at 1280x820", async () => {
    await cdp.navigateAndReady(
      `${baseUrl}/?demo=classic-unreal&lang=ru`,
      '[data-testid="classic-lfs-locks"]',
    );

    const ruMetrics = await cdp.evalJson(`
      const pane = document.querySelector('[data-testid="classic-project-pane"]');
      const sendBtn = document.querySelector('[data-testid="classic-action-send-changes"]');
      const sendLabel = document.querySelector('[data-testid="classic-action-send-label"]');
      const sendBadge = document.querySelector('[data-testid="classic-send-badge"]');
      const updateBtn = document.querySelector('[data-testid="classic-action-update"]');
      const updateLabel = document.querySelector('[data-testid="classic-action-update-label"]');
      const lfsRows = Array.from(document.querySelectorAll('[data-testid="classic-lfs-locks"] li'));
      const footer = document.querySelector('[data-testid="operation-drawer"]');
      const sendLabelCs = getComputedStyle(sendLabel);
      return {
        sendBtnText: sendBtn.textContent,
        sendBadgeText: sendBadge.textContent,
        sendLabelTruncated: sendLabel.scrollWidth > sendLabel.clientWidth + 1,
        sendLabelOverflowStyle: sendLabelCs.textOverflow,
        sendBadgeTruncated: sendBadge.scrollWidth > sendBadge.clientWidth + 1,
        sendBtnOverflowX: sendBtn.scrollWidth > sendBtn.clientWidth + 1,
        updateBtnOverflowX: updateBtn.scrollWidth > updateBtn.clientWidth + 1,
        updateLabelTruncated: updateLabel.scrollWidth > updateLabel.clientWidth + 1,
        paneRect: pane.getBoundingClientRect().toJSON(),
        paneNeedsScroll: pane.scrollHeight > pane.clientHeight + 1,
        lfsRowRects: lfsRows.map((li) => li.getBoundingClientRect().toJSON()),
        footerRect: footer.getBoundingClientRect().toJSON(),
      };
    `);

    expect(ruMetrics.sendBadgeText).toBe("5 файлов · 1 коммит");
    expect(ruMetrics.sendLabelTruncated).toBe(false);
    expect(ruMetrics.sendLabelOverflowStyle).not.toBe("ellipsis");
    expect(ruMetrics.sendBadgeTruncated).toBe(false);
    expect(ruMetrics.sendBtnOverflowX).toBe(false);
    expect(ruMetrics.updateBtnOverflowX).toBe(false);
    expect(ruMetrics.updateLabelTruncated).toBe(false);

    // Even in Russian with two-line wrapped Send badge, LFS lock rows and footer remain above the fold!
    expect(ruMetrics.paneNeedsScroll).toBe(false);
    expect(ruMetrics.lfsRowRects.length).toBe(2);
    for (const rowRect of ruMetrics.lfsRowRects) {
      expect(rowRect.bottom).toBeLessThanOrEqual(ruMetrics.paneRect.bottom + 1);
      expect(rowRect.bottom).toBeLessThanOrEqual(VIEWPORT.height);
    }
    expect(ruMetrics.footerRect.bottom).toBeLessThanOrEqual(VIEWPORT.height);
  }, 15000);

  it("keeps an overflowing project tab strip free of vertical scrollbars at 1280x820", async () => {
    await cdp.navigateAndReady(
      `${baseUrl}/?demo=classic-unreal&lang=en&tabs=16`,
      '[role="tablist"]',
    );

    const tabMetrics = await cdp.evalJson(`
      const nav = document.querySelector('nav[role="tablist"]');
      const cs = getComputedStyle(nav);
      const tabs = Array.from(nav.querySelectorAll('[role="tab"]'));
      return {
        tabCount: tabs.length,
        overflowX: cs.overflowX,
        overflowY: cs.overflowY,
        scrollWidth: nav.scrollWidth,
        clientWidth: nav.clientWidth,
        scrollHeight: nav.scrollHeight,
        clientHeight: nav.clientHeight,
        headerRect: document.querySelector('[data-testid="classic-top-strip"]').getBoundingClientRect().toJSON(),
      };
    `);

    expect(tabMetrics.tabCount).toBe(16);
    expect(tabMetrics.scrollWidth).toBeGreaterThan(tabMetrics.clientWidth);
    expect(tabMetrics.overflowX).toBe("auto");
    expect(tabMetrics.overflowY).toBe("hidden");
    expect(tabMetrics.scrollHeight).toBeLessThanOrEqual(tabMetrics.clientHeight + 1);
  }, 15000);

  it("renders Classic Generic and Classic Empty cleanly at 1280x820 with visible footer and no desktop-picker clutter", async () => {
    await cdp.navigateAndReady(
      `${baseUrl}/?demo=classic-generic&lang=en`,
      '[data-testid="branch-connect-tracker-link"]',
    );

    const genericMetrics = await cdp.evalJson(`
      const link = document.querySelector('[data-testid="branch-connect-tracker-link"]');
      const footer = document.querySelector('[data-testid="operation-drawer"]');
      return {
        connectInMyTasks: Boolean(link.closest('[data-testid="branch-section-my-tasks"]')),
        connectLinkHeight: Math.round(link.getBoundingClientRect().height),
        footerBottom: footer.getBoundingClientRect().bottom,
        hasCollapsedCopyBtn: Boolean(document.querySelector('[data-testid="drawer-copy-diagnostics-btn"]')),
      };
    `);
    expect(genericMetrics.connectInMyTasks).toBe(true);
    expect(genericMetrics.connectLinkHeight).toBeLessThanOrEqual(24);
    expect(genericMetrics.footerBottom).toBeLessThanOrEqual(VIEWPORT.height);
    expect(genericMetrics.hasCollapsedCopyBtn).toBe(false);

    await cdp.navigateAndReady(
      `${baseUrl}/?demo=classic-empty&lang=en`,
      '[data-testid="welcome-empty-workspace"]',
    );

    const emptyMetrics = await cdp.evalJson(`
      const footer = document.querySelector('[data-testid="operation-drawer"]');
      const versionPill = document.querySelector('[data-testid="status-bar-version-indicator"]');
      return {
        hasDesktopPickerNote: Boolean(document.querySelector('[data-testid="welcome-desktop-picker-note"]')),
        hasCollapsedCopyBtn: Boolean(document.querySelector('[data-testid="drawer-copy-diagnostics-btn"]')),
        footerBottom: footer.getBoundingClientRect().bottom,
        versionPillBottom: versionPill.getBoundingClientRect().bottom,
      };
    `);
    expect(emptyMetrics.hasDesktopPickerNote).toBe(false);
    expect(emptyMetrics.hasCollapsedCopyBtn).toBe(false);
    expect(emptyMetrics.footerBottom).toBeLessThanOrEqual(VIEWPORT.height);
    expect(emptyMetrics.versionPillBottom).toBeLessThanOrEqual(VIEWPORT.height);
  }, 15000);
});
