import { test, expect } from "@playwright/test";
async function fixture(page, encryptedFile = true) {
  await page.addInitScript(
    ({ encryptedFile }) => {
      const storage = { encryptedFile, locked: encryptedFile };
      const calls = [];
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
        youtubeChannelId: "@RabbiOrlofsky",
        driveFolder: "",
        timezone: "UTC",
        series,
        accounts: {},
      };
      const episodes = [
        {
          id: "local-episode",
          series: "main",
          title: "Local fixture",
          number: 1,
          parsha: "",
          year: 2026,
          date: "",
          time: "20:00",
          timezone: "UTC",
          recordedDate: "",
          recordedTime: "",
          publishAt: null,
          sponsorship: "Sponsor",
          showNotes: "Video-only notes",
          descriptionOverride: null,
          slugOverride: null,
          createdAt: "2026-12-15T00:00:00Z",
          updatedAt: "2026-12-15T00:00:00Z",
          revision: 0,
          media: {},
          remote: {},
          operations: {},
          submitted: null,
          torahSubmission: null,
          computed: {
            title: "Local fixture (Ep. 1)",
            slug: "1",
            filename: "fixture.mp3",
            objectName: "fixture.mp3",
            description: "Video-only notes",
            audioUrl: "",
            suggestedAudioUrl: "",
            youtubeUrl: "",
            scheduleError: null,
          },
          torah: {
            ready: false,
            reasons: ["Not ready"],
            changedFields: [],
            stage: "Preparing",
            lectureId: null,
          },
        },
      ];
      let callbackId = 0;
      Object.assign(window, {
        isTauri: true,
        __workspaceCalls: calls,
        __TAURI_INTERNALS__: {
          transformCallback: () => ++callbackId,
          invoke: async (command, args) => {
            calls.push({ command, args });
            if (command === "plugin:event|listen") return callbackId;
            if (command === "get_settings") return structuredClone(settings);
            if (command === "list_episodes") return structuredClone(episodes);
            if (command === "credential_storage_status") return { ...storage };
            if (command === "credential_status") return ["torah-password"];
            if (
              command === "unlock_credential_vault" ||
              command === "create_credential_vault"
            ) {
              storage.encryptedFile = true;
              storage.locked = false;
              return;
            }
            if (command === "lock_credential_vault") {
              storage.locked = true;
              return;
            }
            if (command === "remove_episode_local") {
              episodes.splice(0);
              return;
            }
            throw new Error("Unexpected command " + command);
          },
        },
      });
    },
    { encryptedFile },
  );
  await page.goto("/");
}
test("vault unlock happens once and password inputs do not survive the operation", async ({
  page,
}) => {
  await fixture(page);
  await expect(
    page.getByRole("heading", { name: "Credential vault locked" }),
  ).toBeVisible();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page
    .getByLabel("Vault password", { exact: true })
    .fill("fixture master password");
  await page.getByRole("button", { name: "Unlock vault", exact: true }).click();
  await expect(
    page.getByText("Encrypted file unlocked for this app session.", {
      exact: false,
    }),
  ).toBeVisible();
  await expect(page.locator("#vault-form")).toHaveCount(0);
  await page.getByRole("button", { name: /^Episodes/ }).click();
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  expect(
    await page.evaluate(
      () =>
        window["__workspaceCalls"].filter(
          (v) => v.command === "unlock_credential_vault",
        ).length,
    ),
  ).toBe(1);
  await page.getByRole("button", { name: "Lock credentials" }).click();
  await expect(
    page.getByRole("button", { name: "Unlock vault", exact: true }),
  ).toBeVisible();
  await expect(page.getByLabel("Vault password", { exact: true })).toHaveValue(
    "",
  );
});
test("local removal requires its own review and never calls remote deletion", async ({
  page,
}) => {
  await fixture(page, false);
  await page.getByText("Local fixture", { exact: true }).click();
  await page.getByRole("button", { name: "Remove from this Mac…" }).click();
  await page.getByRole("button", { name: "Keep episode" }).click();
  expect(
    await page.evaluate(() =>
      window["__workspaceCalls"].some(
        (v) => v.command === "remove_episode_local",
      ),
    ),
  ).toBe(false);
  await page.getByRole("button", { name: "Remove from this Mac…" }).click();
  await page
    .getByRole("button", { name: "Remove local episode", exact: true })
    .click();
  await expect(page.getByText("Local fixture", { exact: true })).toHaveCount(0);
  const calls = await page.evaluate(() => window["__workspaceCalls"]);
  expect(
    calls.filter((v) => v.command === "remove_episode_local"),
  ).toHaveLength(1);
  expect(
    calls.some((v) => /delete|publish|submit|cleanup/.test(v.command)),
  ).toBe(false);
});
test("vault creation does not request OS credential access", async ({
  page,
}) => {
  await fixture(page, false);
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page
    .getByLabel("Vault password", { exact: true })
    .fill("fixture master password");
  await page
    .getByLabel("Confirm password", { exact: true })
    .fill("fixture master password");
  await page.getByRole("button", { name: "Create encrypted vault" }).click();
  await expect(
    page.getByRole("button", { name: "Lock credentials" }),
  ).toBeVisible();
  const call = await page.evaluate(() =>
    window["__workspaceCalls"].find(
      (v) => v.command === "create_credential_vault",
    ),
  );
  expect(call.args).toEqual({ password: "fixture master password" });
});
