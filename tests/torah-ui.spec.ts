import { test, expect } from "@playwright/test";

async function desktopFixture(page, ready = true, thumbnail = false) {
  await page.addInitScript(
    ({ ready, thumbnail }) => {
      const now = "2026-12-15T00:00:00Z";
      const series = Object.fromEntries(
        ["main", "parsha", "qa"].map((id) => [
          id,
          {
            name:
              id === "main"
                ? "The Rabbi Orlofsky Show"
                : id === "parsha"
                  ? "Parsha in Five"
                  : "Q&A",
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
            torahConfig: '{"speaker":44,"category":102}',
            sponsorship: id === "main",
            enabled: ["torah"],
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
      const e = {
        id: "episode-1",
        series: "main",
        title: "Reviewed episode",
        number: 1,
        parsha: "",
        year: 2026,
        date: "",
        time: "20:00",
        timezone: "America/New_York",
        recordedDate: "",
        recordedTime: "",
        publishAt: null,
        sponsorship: "",
        descriptionOverride: null,
        slugOverride: null,
        createdAt: now,
        updatedAt: now,
        revision: 0,
        media: thumbnail
          ? {
              thumbnail: {
                name: "cover.png",
                identity: "cover-1",
                path: "/cover.png",
                size: 68,
                modified: 1,
                kind: "thumbnail",
              },
            }
          : {},
        remote: { torahUpload: { id: "7", verified: ready } },
        operations: {},
        submitted: null,
        torahSubmission: null,
        computed: {
          title: "Reviewed episode",
          slug: "1",
          filename: "episode.mp3",
          objectName: "episode.mp3",
          description: "First line\nSecond line",
          audioUrl: "",
          suggestedAudioUrl: "https://example.invalid/episode.mp3",
          youtubeUrl: "",
          scheduleError: null,
        },
        torah: {
          ready,
          reasons: ready
            ? []
            : ["Wait for Torah Anytime to finish importing the Drive video."],
          changedFields: [],
          title: "Reviewed episode",
          description: "First line\nSecond line",
          publication: null,
          stage: ready ? "Ready for review" : "Waiting for ingestion",
          lectureId: null,
        },
      };
      const calls = [];
      let authorized = false;
      const callbacks = {};
      const listeners = {};
      let callbackId = 0;
      Object.assign(window, {
        isTauri: true,
        __ipcCalls: calls,
        __emitMediaDrag: (type, payload) =>
          callbacks[listeners[`tauri://drag-${type}`]]({ payload }),
        __TAURI_INTERNALS__: {
          transformCallback: (handler) => {
            callbacks[++callbackId] = handler;
            return callbackId;
          },
          invoke: async (command, args) => {
            calls.push(command);
            if (command === "credential_storage_status")
              return { encryptedFile: true, locked: false };
            let result;
            if (command === "plugin:event|listen") {
              listeners[args.event] = args.handler;
              result = 1;
            } else if (command === "select_media") {
              e.media[args.kind] = {
                name: args.path.split("/").pop(),
                size: 1024,
              };
              result = e;
            } else if (command === "thumbnail_preview")
              result =
                "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aAscAAAAASUVORK5CYII=";
            else if (command === "list_episodes") result = [e];
            else if (command === "get_settings") result = settings;
            else if (command === "update_episode") {
              Object.assign(e, args.patch);
              e.computed.title = e.title;
              e.torah.title = e.title;
              if (authorized) e.torah.changedFields = ["title"];
              result = e;
            } else if (command === "submit_torah") {
              if (authorized) throw new Error("Duplicate submission");
              authorized = true;
              e.torahSubmission = {
                snapshot: {
                  title: e.torah.title,
                  description: e.torah.description,
                  publication: null,
                },
                stage: "Authorized",
              };
              e.torah.ready = false;
              e.torah.stage = "Authorized";
              e.torah.reasons = ["A submission is already authorized."];
              result = e;
            } else throw new Error("Unexpected command " + command);
            return JSON.parse(JSON.stringify(result));
          },
        },
      });
    },
    { ready, thumbnail },
  );
  await page.goto("/");
  await page
    .getByRole("button", { name: "Reviewed episode", exact: true })
    .click();
}

test("only Submit authorizes the final workflow, and it cannot be double-clicked", async ({
  page,
}) => {
  await desktopFixture(page);
  await page.locator('[data-field="title"]').fill("Latest reviewed title");
  await expect(
    page.getByRole("heading", { name: "Latest reviewed title", exact: true }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () => window["__ipcCalls"].filter((c) => c === "submit_torah").length,
    ),
  ).toBe(0);
  const submit = page.getByRole("button", {
    name: "Submit to Torah Anytime",
    exact: true,
  });
  await expect(submit).toBeEnabled();
  await submit.evaluate((button: HTMLButtonElement) => {
    button.click();
    button.click();
  });
  await expect(submit).toBeDisabled();
  expect(
    await page.evaluate(
      () => window["__ipcCalls"].filter((c) => c === "submit_torah").length,
    ),
  ).toBe(1);
  await page.locator('[data-field="title"]').fill("Changed after click");
  await expect(
    page.getByText("Changes after authorization: title.", { exact: false }),
  ).toBeVisible();
  await expect(page.locator("#submission-preview .preview")).toContainText(
    "Latest reviewed title",
  );
  expect(
    await page.evaluate(
      () => window["__ipcCalls"].filter((c) => c === "submit_torah").length,
    ),
  ).toBe(1);
});
test("Submit stays disabled while ingestion is incomplete", async ({
  page,
}) => {
  await desktopFixture(page, false);
  await expect(
    page.getByRole("button", { name: "Submit to Torah Anytime", exact: true }),
  ).toBeDisabled();
  await expect(page.locator("#submission-preview")).toContainText(
    "finish importing",
  );
  expect(
    await page.evaluate(
      () => window["__ipcCalls"].filter((c) => c === "submit_torah").length,
    ),
  ).toBe(0);
});

for (const platform of ["MacIntel", "Win32"]) {
  test(`native file drops select media on ${platform} Retina displays and reject multiple files`, async ({
    browser,
  }) => {
    const context = await browser.newContext({ deviceScaleFactor: 2 });
    const page = await context.newPage();
    await page.addInitScript((platform) => {
      Object.defineProperty(navigator, "platform", { value: platform });
    }, platform);
    await desktopFixture(page);
    const row = page.locator('[data-drop-kind="audio"]');
    await row.scrollIntoViewIfNeeded();
    const box = await row.boundingBox();
    const emit = async (type, paths) =>
      page.evaluate(
        ({ type, paths, box }) => {
          window.__emitMediaDrag(type, {
            paths,
            position: {
              x:
                (box.x + box.width / 2) *
                (navigator.platform.startsWith("Mac") ? 1 : devicePixelRatio),
              y:
                (box.y + box.height / 2) *
                (navigator.platform.startsWith("Mac") ? 1 : devicePixelRatio),
            },
          });
        },
        { type, paths, box },
      );
    await emit("over", []);
    await expect(row).toHaveClass(/drag-over/);
    await emit("leave", []);
    await expect(row).not.toHaveClass(/drag-over/);
    await emit("over", []);
    await emit("drop", ["/media/episode.mp3"]);
    await expect(row).toContainText("episode.mp3");
    await emit("drop", ["/media/one.mp3", "/media/two.mp3"]);
    await expect(
      page.getByText("Error: Drop one file onto the matching media row."),
    ).toBeVisible();
    expect(
      await page.evaluate(
        () => window.__ipcCalls.filter((c) => c === "select_media").length,
      ),
    ).toBe(1);
    await context.close();
  });
}

test("episode list displays a saved thumbnail", async ({ page }) => {
  await desktopFixture(page, true, true);
  await page.getByRole("button", { name: "All episodes", exact: true }).click();
  const image = page.locator(".thumb img");
  await expect(image).toBeVisible();
  await expect(image).toHaveJSProperty("naturalWidth", 1);
});

test("remote status inspection does not authorize or retry a submission", async ({
  page,
}) => {
  await desktopFixture(page);
  await page.evaluate(() => {
    const ipc = window["__TAURI_INTERNALS__"];
    const original = ipc.invoke;
    ipc.invoke = async (command, args) => {
      if (command === "check_remote_status") {
        window["__ipcCalls"].push(command);
        return "Existing lecture inspected; no remote changes.";
      }
      const result = await original(command, args);
      if (command === "list_episodes" || command === "update_episode") {
        const episode = command === "list_episodes" ? result[0] : result;
        episode.operations.torahSubmit = {
          status: "Failed",
          message:
            "Lecture created, but the requested Torah Anytime series could not be verified.",
        };
      }
      return result;
    };
  });
  await page.locator('[data-field="title"]').fill("Inspected episode");
  await expect(
    page.getByRole("heading", { name: "Inspected episode", exact: true }),
  ).toBeVisible();
  await page.getByRole("button", { name: "All episodes" }).click();
  await page.getByText("Inspected episode", { exact: true }).click();
  await expect(
    page.getByText("Verification needed", { exact: true }),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Check remote status", exact: true })
    .click();
  await expect(page.locator("#notice")).toContainText(
    "Existing lecture inspected",
  );
  const calls = await page.evaluate(() => window["__ipcCalls"]);
  expect(calls).toContain("check_remote_status");
  expect(calls).not.toContain("submit_torah");
  expect(calls).not.toContain("retry_operation");
});
