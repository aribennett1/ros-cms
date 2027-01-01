import { test, expect, type Page } from "@playwright/test";
import type { EpisodeView } from "../src/types/EpisodeView";
import type { Media } from "../src/types/Media";
import type { Resource } from "../src/types/Resource";
import type { Operation } from "../src/types/Operation";
import type { TorahSnapshot } from "../src/types/TorahSnapshot";

type FixtureEpisode = Omit<
  EpisodeView,
  "squarespace" | "media" | "remote" | "operations" | "torahSubmission"
> & {
  media: Record<string, Pick<Media, "name" | "size"> & Partial<Media>>;
  remote: Record<string, Pick<Resource, "id" | "verified"> & Partial<Resource>>;
  operations: Record<
    string,
    Pick<Operation, "status" | "message"> & Partial<Operation>
  >;
  torahSubmission: {
    snapshot: Pick<TorahSnapshot, "title" | "description" | "publication">;
    stage: string;
    lectureId?: string;
  } | null;
};
type DragPayload = { paths: string[]; position: { x: number; y: number } };
type FixtureCallback = (event: { payload: DragPayload }) => void;
type FixtureInvoke = (
  command: string,
  args?: Record<string, unknown>,
) => Promise<unknown>;
declare global {
  interface Window {
    __ipcCalls: string[];
    __emitMediaDrag: (type: string, payload: DragPayload) => void;
    __TAURI_INTERNALS__: {
      invoke: FixtureInvoke;
      transformCallback: (handler: FixtureCallback) => number;
    };
  }
}

async function desktopFixture(page: Page, ready = true, thumbnail = false) {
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
      const e: FixtureEpisode = {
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
        showNotes: "",
        torahCategory: null,
        torahSubcategory: null,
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
          squarespaceBlurb: "",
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
      const calls: string[] = [];
      let authorized = false;
      const callbacks: Record<number, FixtureCallback> = {};
      const listeners: Record<string, number> = {};
      let callbackId = 0;
      Object.assign(window, {
        isTauri: true,
        __ipcCalls: calls,
        __emitMediaDrag: (type: string, payload: DragPayload) =>
          callbacks[listeners[`tauri://drag-${type}`]]({ payload }),
        __TAURI_INTERNALS__: {
          transformCallback: (handler: FixtureCallback) => {
            callbacks[++callbackId] = handler;
            return callbackId;
          },
          invoke: async (
            command: string,
            args: Record<string, unknown> = {},
          ) => {
            calls.push(command);
            if (command === "credential_storage_status")
              return { encryptedFile: true, locked: false };
            let result;
            if (command === "plugin:event|listen") {
              listeners[String(args.event)] = Number(args.handler);
              result = 1;
            } else if (command === "select_media") {
              e.media[String(args.kind)] = {
                name: String(args.path).split("/").pop() || "",
                size: 1024,
              };
              result = e;
            } else if (command === "thumbnail_preview")
              result =
                "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aAscAAAAASUVORK5CYII=";
            else if (command === "list_episodes") result = [e];
            else if (command === "list_shorts")
              return {
                items: [],
                lastChecked: null,
                lastError: null,
                syncing: false,
                progress: null,
                directory: "~/Downloads/ROS Shorts/",
              };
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
    .getByRole("button", { name: "Reviewed episode (Ep. 1)", exact: true })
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
test("completed lecture edits keep Submit and show the current review", async ({
  page,
}) => {
  await desktopFixture(page);
  await page.evaluate(() => {
    const internals = window["__TAURI_INTERNALS__"];
    const invoke = internals.invoke;
    internals.invoke = async (command, args) => {
      const result = await invoke(command, args);
      if (["list_episodes", "update_episode"].includes(command)) {
        const e = (
          command === "list_episodes" ? (result as FixtureEpisode[])[0] : result
        ) as FixtureEpisode;
        e.submitted = { lectureId: "500181" };
        e.torahSubmission = {
          snapshot: {
            title: "Previously submitted title",
            description: "Old description",
            publication: null,
          },
          stage: "Submitted",
          lectureId: "500181",
        };
        e.torah.ready = true;
        e.torah.stage = "Submitted";
        e.torah.lectureId = "500181";
        e.torah.changedFields = ["title"];
      }
      return result;
    };
  });
  await page.locator('[data-field="title"]').fill("Replacement title");
  await expect(page.locator("#submission-preview .preview")).toContainText(
    "Replacement title",
  );
  await expect(page.locator("#submission-preview .preview")).not.toContainText(
    "Previously submitted title",
  );
  await expect(
    page.getByText("Edits awaiting submission: title.", { exact: false }),
  ).toBeVisible();
  const submit = page.getByRole("button", {
    name: "Submit to Torah Anytime",
    exact: true,
  });
  await expect(submit).toBeEnabled();
  expect(
    await page.evaluate(
      () => window["__ipcCalls"].filter((c) => c === "submit_torah").length,
    ),
  ).toBe(0);
  await submit.click();
  await expect(submit).toBeDisabled();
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
    if (!box) throw new Error("The audio drop row has no bounding box.");
    const emit = async (type: string, paths: string[]) =>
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
        const episode = (
          command === "list_episodes" ? (result as FixtureEpisode[])[0] : result
        ) as FixtureEpisode;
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
  await page
    .getByRole("button", { name: "Inspected episode (Ep. 1)", exact: true })
    .click();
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
