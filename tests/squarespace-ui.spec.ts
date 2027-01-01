import { test, expect } from "@playwright/test";
async function fixture(page) {
  await page.addInitScript(() => {
    const series = Object.fromEntries(
      ["main", "parsha", "qa"].map((id) => [
        id,
        {
          name: id,
          short: id,
          color: "#416c55",
          bucket: "fixture",
          directory: "",
          prefix: "https://example.invalid/",
          descriptionTemplate: "",
          collectionId: "",
          templateId: "",
          playlistId: "",
          driveFolder: "",
          torahConfig: "",
          sponsorship: id === "main",
          enabled: [],
        },
      ]),
    );
    const settings = {
      googleClientId: "",
      driveFolder: "",
      timezone: "America/New_York",
      series,
      accounts: {},
    };
    const calls = [];
    const callbacks = {};
    const listeners = {};
    let callbackId = 0;
    let resolveConnection;
    let rejectConnection;
    let connected = false;
    Object.assign(window, {
      isTauri: true,
      __sqCalls: calls,
      __finishSquarespace: () => {
        connected = true;
        settings.accounts["squarespace"] =
          "Verified: simultaneous browser/API check passed";
        resolveConnection(
          "Squarespace read-only access verified. Simultaneous browser/API verification passed.",
        );
      },
      __emitSquarespace: (message) => {
        callbacks[listeners["squarespace-auth-progress"]]({ payload: message });
      },
      __TAURI_INTERNALS__: {
        transformCallback: (handler) => {
          callbacks[++callbackId] = handler;
          return callbackId;
        },
        invoke: async (command, args) => {
          calls.push({ command, args });
          if (command === "plugin:event|listen") {
            listeners[args.event] = args.handler;
            return callbackId;
          }
          if (command === "credential_storage_status")
            return { encryptedFile: true, locked: false };
          if (command === "list_episodes") return [];
          if (command === "list_shorts")
            return {
              items: [],
              lastChecked: null,
              lastError: null,
              syncing: false,
              progress: null,
              directory: "~/Downloads/ROS Shorts/",
            };
          if (command === "get_settings")
            return JSON.parse(JSON.stringify(settings));
          if (command === "credential_status")
            return connected ? ["squarespace-auth"] : [];
          if (command === "connect_squarespace")
            return new Promise((resolve, reject) => {
              resolveConnection = resolve;
              rejectConnection = reject;
            });
          if (command === "cancel_squarespace") {
            setTimeout(
              () =>
                rejectConnection(new Error("Squarespace sign-in cancelled.")),
              30,
            );
            return;
          }
          if (command === "test_connection") {
            if (args.platform !== "squarespace")
              throw new Error("Wrong platform");
            if (!connected) throw new Error("No verified session; reconnect");
            return "Saved Squarespace connection verified.";
          }
          if (command === "save_credential") {
            connected = false;
            delete settings.accounts["squarespace"];
            return;
          }
          throw new Error("Unexpected command " + command);
        },
      },
    });
  });
  await page.goto("/");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  return page.locator("#squarespace-settings");
}
test("Connect waits for verification; Test connection calls the read-only backend check", async ({
  page,
}) => {
  const card = await fixture(page);
  await card
    .getByRole("button", { name: "Connect Squarespace", exact: true })
    .click();
  await expect(
    card.getByRole("button", { name: "Test connection", exact: true }),
  ).toBeDisabled();
  await page.evaluate(() =>
    window["__emitSquarespace"](
      "Simultaneous browser/API access has not passed yet.",
    ),
  );
  await expect(card.locator("#squarespace-status")).toHaveText(
    "Simultaneous browser/API access has not passed yet.",
  );
  expect(
    await page.evaluate(
      () =>
        window["__sqCalls"].filter((c) => c.command === "test_connection")
          .length,
    ),
  ).toBe(0);
  await page.evaluate(() => window["__finishSquarespace"]());
  await expect(card.locator("#squarespace-status")).toContainText(
    "verification passed",
  );
  await card
    .getByRole("button", { name: "Test connection", exact: true })
    .click();
  await expect(card.locator("#squarespace-status")).toHaveText(
    "Saved Squarespace connection verified.",
  );
  const checks = await page.evaluate(() =>
    window["__sqCalls"].filter((c) => c.command === "test_connection"),
  );
  expect(checks).toHaveLength(1);
  expect(checks[0].args.platform).toBe("squarespace");
  expect(
    await page.evaluate(
      () =>
        window["__sqCalls"].filter((c) => c.command === "connect_squarespace")
          .length,
    ),
  ).toBe(1);
});
test("explicit simultaneous test uses browser connection flow and supports cancellation", async ({
  page,
}) => {
  const card = await fixture(page);
  await card
    .getByRole("button", { name: "Test simultaneous use", exact: true })
    .click();
  await expect(
    card.getByRole("button", { name: "Cancel sign-in", exact: true }),
  ).toBeVisible();
  await card
    .getByRole("button", { name: "Cancel sign-in", exact: true })
    .click();
  await expect(card.locator("#squarespace-status")).toContainText("cancelled");
  await expect(
    card.getByRole("button", { name: "Reconnect", exact: true }),
  ).toBeEnabled();
  expect(
    await page.evaluate(
      () =>
        window["__sqCalls"].filter((c) => c.command === "cancel_squarespace")
          .length,
    ),
  ).toBe(1);
});
test("test failure does not show a connected state", async ({ page }) => {
  const card = await fixture(page);
  await card
    .getByRole("button", { name: "Test connection", exact: true })
    .click();
  await expect(card.locator("#squarespace-status")).toContainText(
    "No verified session; reconnect",
  );
  await expect(
    card.getByRole("button", { name: "Reconnect", exact: true }),
  ).toBeEnabled();
});
