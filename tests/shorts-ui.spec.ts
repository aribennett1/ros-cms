import { test, expect } from "@playwright/test";

async function fixture(page, unavailable = false) {
  await page.addInitScript((unavailable) => {
    const calls = [];
    const handlers = new Map();
    const listeners = new Map();
    let callbackId = 0;
    const ingestion = {
      status: "ingested",
      uploadId: "42",
      requestedAt: "now",
      completedAt: "now",
      error: null,
      nextAttempt: 0,
    };
    const shorts = {
      items: [
        {
          id: "ready",
          title: "An imported Short",
          publishedAt: "2026-12-31T15:00:00Z",
          width: 720,
          height: 1280,
          status: "imported",
          localPath: null,
          downloadedAt: null,
          processedAt: null,
          lastError: null,
          ingestion,
        },
        {
          id: "failed",
          title: "A failed Short",
          publishedAt: "2026-12-31T14:00:00Z",
          width: 720,
          height: 1280,
          status: "failed",
          localPath: null,
          downloadedAt: null,
          processedAt: null,
          lastError: null,
          ingestion: {
            ...ingestion,
            status: "failed",
            error: "Import interrupted",
          },
        },
        {
          id: "upload-failed",
          title: "Upload needs a retry",
          publishedAt: "2026-12-31T13:00:00Z",
          width: 720,
          height: 1280,
          status: "downloaded",
          localPath: "/Downloads/ROS Shorts/upload.mp4",
          downloadedAt: "now",
          processedAt: "already processed",
          lastError: null,
          ingestion: {
            ...ingestion,
            status: "failed",
            error: "Sign in to Torah Anytime",
          },
        },
        {
          id: "metadata-pending",
          title: "Unresolved video",
          publishedAt: "2026-12-31T12:00:00Z",
          width: 0,
          height: 0,
          status: "metadata_pending",
          localPath: null,
          downloadedAt: null,
          processedAt: null,
          lastError: "Dimensions unavailable",
          ingestion: { ...ingestion, status: "" },
        },
      ],
      lastChecked: "2026-12-31T16:00:00Z",
      lastError: null,
      syncing: false,
      progress: null,
    };
    const series = Object.fromEntries(
      ["main", "parsha", "qa"].map((id) => [
        id,
        { name: id, short: id, color: "#416c55", enabled: [] },
      ]),
    );
    Object.assign(window, {
      isTauri: true,
      __shortsCalls: calls,
      __showShortsProgress: () => {
        shorts.items = [];
        shorts.syncing = true;
        shorts.progress =
          "Checked 50 uploads across 1 page; found 0 new vertical videos.";
        for (const callback of listeners.get("shorts-changed") ?? [])
          handlers.get(callback)?.({ event: "shorts-changed", payload: null });
      },
      __emitShortImport: () => {
        shorts.items[1].status = "imported";
        shorts.items[1].ingestion.status = "ingested";
        shorts.items[1].ingestion.error = null;
        shorts.items[1].lastError = null;
        for (const callback of listeners.get("shorts-changed") ?? [])
          handlers.get(callback)?.({ event: "shorts-changed", payload: null });
      },
      __TAURI_INTERNALS__: {
        transformCallback: (callback) => {
          handlers.set(++callbackId, callback);
          return callbackId;
        },
        invoke: async (command, args) => {
          calls.push({ command, args });
          if (command === "plugin:event|listen") {
            const list = listeners.get(args.event) ?? [];
            list.push(args.handler);
            listeners.set(args.event, list);
            return callbackId;
          }
          if (command === "credential_storage_status")
            return { encryptedFile: true, locked: false };
          if (command === "list_episodes") return [];
          if (command === "get_settings")
            return { series, timezone: "UTC", accounts: {} };
          if (command === "list_shorts") {
            if (unavailable) throw new Error("Shorts unavailable");
            return structuredClone(shorts);
          }
          if (command === "sync_shorts") {
            shorts.progress = "Sync requested. Waiting for the Shorts worker…";
            return;
          }
          if (command === "update_short") {
            const short = shorts.items.find((s) => s.id === args.id);
            if (args.action === "processed") short.processedAt = "now";
            if (args.action === "ignore") {
              short.status = "ignored";
              short.lastError = null;
            }
            if (args.action === "retry-ingestion") {
              short.ingestion.status = "pending";
              short.ingestion.error = null;
            }
            return;
          }
          throw new Error(`Unexpected command ${command}`);
        },
      },
    });
  }, unavailable);
  await page.goto("/");
  await expect(page.locator('[data-action="shorts"]')).toBeVisible();
}

test("opening Shorts preserves notifications; explicit acknowledgment clears them", async ({
  page,
}) => {
  await fixture(page);
  const indicator = page.locator("[data-shorts-count]");
  await expect(indicator).toHaveText("1");
  await page.getByRole("button", { name: "Shorts", exact: false }).click();
  await expect(
    page.getByRole("heading", { name: "Shorts", exact: true }),
  ).toBeVisible();
  await expect(indicator).toBeVisible();
  await expect(
    page.getByText("In Torah Anytime upload bucket", { exact: true }),
  ).toBeVisible();
  await expect(page.getByRole("button", { name: /submit/i })).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Show in Finder" }),
  ).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Retry download" }),
  ).toHaveCount(0);
  await expect(
    page.getByText("Upload needs a retry", { exact: true }),
  ).toHaveCount(0);
  await page
    .getByRole("button", { name: "Mark processed", exact: true })
    .click();
  await expect(indicator).toBeHidden();
  await expect(
    page.getByRole("button", { name: "Mark processed", exact: true }),
  ).toHaveCount(0);
  await expect(
    page.getByText("An imported Short", { exact: true }),
  ).toHaveCount(0);
  await page.locator('[data-action="episodes"]').click();
  await page.locator('[data-action="shorts"]').click();
  await expect(
    page.getByText("An imported Short", { exact: true }),
  ).toHaveCount(0);
});

test("retries direct ingestion and supports manual sync", async ({ page }) => {
  await fixture(page);
  await page.locator('[data-action="shorts"]').click();
  await page
    .getByRole("button", { name: "Retry Torah Anytime upload" })
    .click();
  await expect(page.getByText("Import interrupted")).toHaveCount(0);
  await page.getByRole("button", { name: "Sync now" }).click();
  await expect(page.locator("#shorts-progress")).toContainText(
    "Sync requested",
  );
  const calls = await page.evaluate(() => window.__shortsCalls);
  expect(
    calls.some(
      (c) =>
        c.command === "update_short" && c.args.action === "retry-ingestion",
    ),
  ).toBeTruthy();
  expect(calls.some((c) => c.command === "sync_shorts")).toBeTruthy();
});

test("background import updates the sidebar while another screen is open", async ({
  page,
}) => {
  await fixture(page);
  await expect(page.locator("[data-shorts-count]")).toHaveText("1");
  await page.evaluate(() => window.__emitShortImport());
  await expect(page.locator("[data-shorts-count]")).toHaveText("2");
  await expect(
    page.getByRole("heading", { name: "Shorts", exact: true }),
  ).toHaveCount(0);
});

test("Shorts errors leave the episode workspace available", async ({
  page,
}) => {
  await fixture(page, true);
  await expect(
    page.getByRole("heading", { name: "Episodes", exact: true }),
  ).toBeVisible();
  await page.locator('[data-action="shorts"]').click();
  await expect(page.getByRole("alert")).toContainText("Shorts unavailable");
  await page.locator('[data-action="episodes"]').click();
  await expect(
    page.getByRole("heading", { name: "Episodes", exact: true }),
  ).toBeVisible();
});

test("an empty in-progress scan shows its progress instead of appearing idle", async ({
  page,
}) => {
  await fixture(page);
  await page.locator('[data-action="shorts"]').click();
  await page.evaluate(() => window.__showShortsProgress());
  await expect(
    page.getByRole("heading", { name: "Checking YouTube uploads…" }),
  ).toBeVisible();
  await expect(page.locator("#shorts-progress")).toContainText(
    "Checked 50 uploads",
  );
  await expect(page.getByRole("button", { name: "Sync now" })).toBeDisabled();
});

test("ignoring metadata hides the video without requesting sync", async ({
  page,
}) => {
  await fixture(page);
  await page.locator('[data-action="shorts"]').click();
  await page.getByRole("button", { name: "Ignore", exact: true }).click();
  await expect(
    page.getByRole("heading", { name: "Manually confirmed not Shorts" }),
  ).toHaveCount(0);
  await expect(page.getByText("Unresolved video", { exact: true })).toHaveCount(
    0,
  );
  await expect(
    page.getByRole("button", { name: "Ignore", exact: true }),
  ).toHaveCount(0);
  const calls = await page.evaluate(() => window.__shortsCalls);
  expect(
    calls.some(
      (c) => c.command === "update_short" && c.args.action === "ignore",
    ),
  ).toBeTruthy();
  expect(calls.some((c) => c.command === "sync_shorts")).toBeFalsy();
});
