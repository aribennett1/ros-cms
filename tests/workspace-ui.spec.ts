import { test, expect } from "@playwright/test";
async function fixture(
  page,
  encryptedFile = true,
  initiallyLocked = encryptedFile,
  requireConnection = false,
  withThumbnail = false,
) {
  await page.addInitScript(
    ({ encryptedFile, initiallyLocked, requireConnection, withThumbnail }) => {
      const storage = { encryptedFile, locked: initiallyLocked };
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
            torahConfig:
              '{"speaker":44,"category":102,"language":1,"projects":[1,9],"shouldBeHd":true}',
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
          torahCategory: null,
          torahSubcategory: null,
          descriptionOverride: null,
          slugOverride: null,
          createdAt: "2026-12-15T00:00:00Z",
          updatedAt: "2026-12-15T00:00:00Z",
          revision: 0,
          media: withThumbnail
            ? {
                audio: { name: "fixture.mp3", path: "/fixture.mp3", size: 100 },
                thumbnail: {
                  name: "fixture.png",
                  path: "/fixture.png",
                  size: 68,
                },
              }
            : {},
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
          squarespace: {
            collectionId: "111111111111111111111111",
            templateId: "",
            title: "Local fixture (Ep. 1)",
            videoId: "bbbbbbbbbbb",
            audioUrl: "https://media.example.invalid/current.mp3",
            audioTitle: "Local fixture (Ep. 1)",
            fileSize: "1234567",
            podcastSummary: "Sponsor and videographer",
            podcastNotes: "Sponsor and videographer",
            episodeNumber: 1,
            contentSponsorship: "Sponsor",
            excerpt: "Sponsor",
            slug: "1",
            thumbnailName: "fixture.png",
            publishAt: "2026-12-20T18:00:00Z",
            preserve: ["Preserve the footer"],
            blockers: [],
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
      if (requireConnection)
        episodes[0].operations.squarespace = {
          status: "Authentication required",
          message: "Verify connection",
          progress: 0,
        };
      let callbackId = 0;
      let resolveDraft;
      let delayConnection = false;
      let resolveConnection;
      Object.assign(window, {
        isTauri: true,
        __workspaceCalls: calls,
        __requireSquarespaceConnection: () => {
          delayConnection = true;
          episodes[0].operations["squarespace"] = {
            status: "Authentication required",
            message: "Pass Squarespace simultaneous-use verification first.",
            progress: 0,
          };
        },
        __finishSquarespaceConnection: () =>
          resolveConnection("Simultaneous-use verification passed"),
        __finishDraft: () => {
          episodes[0].operations["squarespace"] = {
            status: "Scheduled",
            message: "Verified scheduled state and timestamp",
            progress: 100,
          };
          resolveDraft(structuredClone(episodes[0]));
        },
        __TAURI_INTERNALS__: {
          transformCallback: () => ++callbackId,
          invoke: async (command, args) => {
            calls.push({ command, args });
            if (command === "plugin:event|listen") return callbackId;
            if (command === "list_shorts")
              return {
                items: [],
                lastChecked: null,
                lastError: null,
                syncing: false,
                progress: null,
                directory: "~/Downloads/ROS Shorts/",
              };
            if (command === "get_settings") return structuredClone(settings);
            if (command === "list_episodes") return structuredClone(episodes);
            if (command === "episode_duration") return 3723;
            if (command === "thumbnail_preview")
              return "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aD1sAAAAASUVORK5CYII=";
            if (command === "credential_storage_status") return { ...storage };
            if (command === "save_settings") {
              Object.assign(settings, structuredClone(args.settings));
              return;
            }
            if (command === "update_episode") {
              Object.assign(episodes[0], args.patch);
              return structuredClone(episodes[0]);
            }
            if (command === "ensure_squarespace_connection")
              return delayConnection
                ? new Promise((resolve) => {
                    resolveConnection = resolve;
                  })
                : "Simultaneous-use verification passed";
            if (command === "retry_operation") return;
            if (command === "credential_status") return ["torah-password"];
            if (
              command === "unlock_credential_vault" ||
              command === "create_credential_vault"
            ) {
              if (
                command === "unlock_credential_vault" &&
                args.password !== "fixture master password"
              )
                throw new Error("Incorrect vault password");
              storage.encryptedFile = true;
              storage.locked = false;
              return;
            }
            if (command === "lock_credential_vault") {
              storage.locked = true;
              return;
            }
            if (command === "save_squarespace_draft")
              return new Promise((resolve) => {
                resolveDraft = resolve;
              });
            if (command === "remove_episode_local") {
              episodes.splice(0);
              return;
            }
            throw new Error("Unexpected command " + command);
          },
        },
      });
    },
    { encryptedFile, initiallyLocked, requireConnection, withThumbnail },
  );
  await page.goto("/");
}
test("vault unlock happens once and password inputs do not survive the operation", async ({
  page,
}) => {
  await fixture(page);
  const dialog = page.getByRole("dialog", {
    name: "Unlock credentials",
    exact: true,
  });
  await expect(dialog).toBeVisible();
  await expect(
    dialog.getByLabel("Vault password", { exact: true }),
  ).toBeFocused();
  await page
    .getByLabel("Vault password", { exact: true })
    .fill("fixture master password");
  await page.getByRole("button", { name: "Unlock vault", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await page.getByRole("button", { name: "Settings", exact: true }).click();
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
test("episode removal reviews permanent Drive cleanup before calling the backend", async ({
  page,
}) => {
  await fixture(page, false);
  await page
    .getByRole("button", { name: "Local fixture (Ep. 1)", exact: true })
    .click();
  await page.getByRole("button", { name: "Remove from this Mac…" }).click();
  await expect(
    page.getByText(/This permanently deletes the staged video and thumbnail/),
  ).toContainText("including copies in Trash");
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

test("Squarespace scheduling stays automatic and the editor exposes its read-only inspection", async ({
  page,
}) => {
  await fixture(page, false);
  await page
    .getByRole("button", { name: "Local fixture (Ep. 1)", exact: true })
    .click();
  await expect(
    page.getByRole("button", { name: "Schedule main episode on Squarespace" }),
  ).toHaveCount(0);
  await expect(page.locator("#squarespace-plan")).toContainText(
    "Once ready, this automatically duplicates an existing post",
  );
  await expect(
    page.getByRole("button", { name: "Inspect current Squarespace template" }),
  ).toBeEnabled();
  expect(
    await page.evaluate(
      () =>
        window["__workspaceCalls"].filter(
          (c) => c.command === "save_squarespace_draft",
        ).length,
    ),
  ).toBe(0);
});

test("Torah Anytime topic changes clear stale subtopics and can return to series defaults", async ({
  page,
}) => {
  await fixture(page, false);
  await page
    .getByRole("button", { name: "Local fixture (Ep. 1)", exact: true })
    .click();
  const topic = page.getByLabel("Torah Anytime topic", { exact: true });
  const subtopic = page.getByLabel("Torah Anytime subtopic", { exact: true });
  await expect(subtopic).toBeDisabled();
  await topic.selectOption("8");
  await expect(subtopic).toBeEnabled();
  await expect(subtopic.locator('option[value="27"]')).toHaveText(
    "Rosh Hashanah",
  );
  await subtopic.selectOption("27");
  await expect(subtopic).toHaveValue("27");
  await topic.selectOption("23");
  await expect(subtopic).toHaveValue("");
  await expect(subtopic.locator('option[value="27"]')).toHaveCount(0);
  await topic.selectOption("102");
  await expect(subtopic).toBeDisabled();
  await topic.selectOption("");
  await expect(topic).toHaveValue("");
  const patches = await page.evaluate(() =>
    window["__workspaceCalls"]
      .filter((c) => c.command === "update_episode")
      .map((c) => c.args.patch),
  );
  expect(patches).toContainEqual({ torahCategory: 8, torahSubcategory: null });
  expect(patches).toContainEqual({ torahSubcategory: 27 });
  expect(patches).toContainEqual({ torahCategory: 23, torahSubcategory: null });
  expect(patches.at(-1)).toEqual({
    torahCategory: null,
    torahSubcategory: null,
  });
});
test("Torah Anytime default selectors preserve unrelated configuration and clear the old subtopic", async ({
  page,
}) => {
  await fixture(page, false);
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const topic = page.locator('[data-torah-default-topic][data-series="main"]');
  const subtopic = page.locator(
    '[data-torah-default-subtopic][data-series="main"]',
  );
  await topic.selectOption("8");
  await subtopic.selectOption("27");
  await topic.selectOption("102");
  await expect(subtopic).toBeDisabled();
  const config = await page
    .locator('[data-config="torahConfig"][data-series="main"]')
    .inputValue();
  expect(JSON.parse(config)).toMatchObject({
    speaker: 44,
    category: 102,
    subcategory: null,
    projects: [1, 9],
    shouldBeHd: true,
  });
  await expect(
    page.locator(
      '#torah-defaults-main input[data-torah-default-field="speaker"]',
    ),
  ).toHaveValue("44");
});

test("startup unlock errors stay in the dialog and offline work leaves credentials locked", async ({
  page,
}) => {
  await fixture(page);
  const dialog = page.getByRole("dialog", {
    name: "Unlock credentials",
    exact: true,
  });
  await dialog
    .getByLabel("Vault password", { exact: true })
    .fill("wrong password");
  await dialog
    .getByRole("button", { name: "Unlock vault", exact: true })
    .click();
  await expect(dialog.getByRole("alert")).toContainText(
    "Incorrect vault password",
  );
  await expect(
    dialog.getByLabel("Vault password", { exact: true }),
  ).toHaveValue("");
  await dialog
    .getByRole("button", { name: "Work offline", exact: true })
    .click();
  await expect(dialog).toHaveCount(0);
  await expect(
    page.getByRole("heading", { name: "Credential vault locked", exact: true }),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Unlock credentials", exact: true })
    .click();
  await expect(dialog).toBeVisible();
});
test("Squarespace retry repairs verification before resuming the saved operation", async ({
  page,
}) => {
  await fixture(page, false, false, true);
  await page.evaluate(() => window["__requireSquarespaceConnection"]());
  await page
    .getByRole("button", { name: "Local fixture (Ep. 1)", exact: true })
    .click();
  const retry = page.getByRole("button", {
    name: "Verify connection & retry",
    exact: true,
  });
  await retry.click();
  await expect(retry).toBeDisabled();
  const count = () =>
    page.evaluate(
      () =>
        window["__workspaceCalls"].filter(
          (v) => v.command === "retry_operation",
        ).length,
    );
  expect(await count()).toBe(0);
  await page.evaluate(() => window["__finishSquarespaceConnection"]());
  await expect.poll(count).toBe(1);
  const commands = await page.evaluate(() =>
    window["__workspaceCalls"].map((v) => v.command),
  );
  expect(commands.indexOf("ensure_squarespace_connection")).toBeLessThan(
    commands.indexOf("retry_operation"),
  );
});

test("episode thumbnails survive searching and clearing results", async ({
  page,
}) => {
  await fixture(page, true, false, false, true);
  const thumbnail = page.locator(
    '#episode-results [data-thumbnail-id="local-episode"] img',
  );
  await expect(thumbnail).toBeVisible();
  const search = page.getByRole("searchbox", { name: "Search episodes" });
  await search.fill("Local");
  await expect(thumbnail).toBeVisible();
  await expect(page.locator("#episode-count")).toHaveText("1 episode");
  await search.fill("no matching title");
  await expect(
    page.getByText("No matching episodes", { exact: true }),
  ).toBeVisible();
  await expect(page.locator("#episode-count")).toHaveText("0 episodes");
  await search.fill("");
  await expect(thumbnail).toBeVisible();
  await expect(page.locator("#episode-count")).toHaveText("1 episode");
  const calls = await page.evaluate(() => window["__workspaceCalls"]);
  expect(
    calls.filter((call) => call.command === "thumbnail_preview"),
  ).toHaveLength(1);
});

test("episode lengths survive filtering and missing media shows an unavailable label", async ({
  page,
}) => {
  await fixture(page, true, false, false, true);
  const duration = page.locator('[data-duration-id="local-episode"]');
  await expect(duration).toHaveText("1:02:03");
  const search = page.getByRole("searchbox", { name: "Search episodes" });
  await search.fill("no matching title");
  await expect(duration).toHaveCount(0);
  await search.fill("");
  await expect(duration).toHaveText("1:02:03");
  const calls = await page.evaluate(() => window["__workspaceCalls"]);
  expect(
    calls.filter((call) => call.command === "episode_duration"),
  ).toHaveLength(1);
});

test("episodes without media show length unavailable", async ({ page }) => {
  await fixture(page, true, false);
  await expect(page.locator('[data-duration-id="local-episode"]')).toHaveText(
    "Length unavailable",
  );
});
