import appIconUrl from "../icon.png";
import parshaAliases from "./data/parsha-aliases.json";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { ShortsView } from "./types/ShortsView";
import type { EpisodeView } from "./types/EpisodeView";
import type { Settings as RawSettings } from "./types/Settings";
import type { Series } from "./types/Series";
import type { Operation } from "./types/Operation";
import type { TorahConfig } from "./types/TorahConfig";
import torahTopics from "./data/torah-topics.json";
type Settings = Omit<RawSettings, "series"> & {
  series: Record<string, Series>;
};
const OP_NAMES: Record<string, string> = {
  audio: "Backblaze audio",
  audioRename: "Audio filename",
  audioCleanup: "Backblaze original file cleanup",
  youtube: "YouTube video",
  youtubeCleanup: "YouTube original video cleanup",
  youtubeMetadata: "YouTube details & schedule",
  youtubeThumbnail: "YouTube thumbnail",
  driveVideo: "Drive video",
  driveThumbnail: "Drive thumbnail",
  squarespace: "Squarespace post",
  torahIngest: "Torah Anytime ingestion",
  torahSubmit: "Torah Anytime submission",
  driveVideoSharing: "Drive video sharing",
};
const REVIEW_RESUME: Record<
  string,
  { reconcile: string; retry: string; hint: string }
> = {
  audio: {
    reconcile: "File is in Backblaze",
    retry: "Upload again",
    hint: "No URLs or file IDs to paste — the app checks your bucket using this episode’s filename and metadata.",
  },
  audioRename: {
    reconcile: "Rename is in Backblaze",
    retry: "Retry rename",
    hint: "No manual IDs needed — the app verifies the destination object name in Backblaze.",
  },
  squarespace: {
    reconcile: "Draft and thumbnail are in Squarespace",
    retry: "Retry thumbnail upload",
    hint: "Confirm after checking that the saved duplicate has the intended thumbnail. Retry sends the thumbnail again using the saved duplicate ID.",
  },
};
const derived = (episode: EpisodeView, _settings: Settings) => episode.computed;
const root = document.querySelector<HTMLDivElement>("#app")!;
const state: {
  episodes: EpisodeView[];
  settings: Settings;
  screen: string;
  active: string | null;
  filter: string;
  query: string;
  modal: boolean;
  saved: boolean;
} = {
  episodes: [],
  settings: null as unknown as Settings,
  screen: "episodes",
  active: null,
  filter: "all",
  query: "",
  modal: false,
  saved: true,
};
let shorts: ShortsView = {
  items: [],
  lastChecked: null,
  lastError: null,
  syncing: false,
  progress: null,
};
function shortsCount() {
  return shorts.items.filter(
    (s) => ["downloaded", "imported"].includes(s.status) && !s.processedAt,
  ).length;
}
function shortsIndicator() {
  const count = shortsCount();
  return `<span data-shorts-count class="shorts-indicator" ${count ? "" : "hidden"} aria-label="${count} unprocessed Shorts">${count}</span>`;
}
async function refreshShorts() {
  try {
    shorts = await invoke<ShortsView>("list_shorts");
  } catch (error) {
    shorts = { ...shorts, lastError: String(error) };
  }
  if (state.screen === "shorts") render();
  else
    for (const indicator of root.querySelectorAll<HTMLElement>(
      "[data-shorts-count]",
    )) {
      const count = shortsCount();
      indicator.hidden = !count;
      indicator.textContent = String(count);
      indicator.setAttribute("aria-label", `${count} unprocessed Shorts`);
    }
}
function ingestionLabel(status: string) {
  return (
    (
      {
        ingested: "In Torah Anytime upload bucket",
        importing: "Importing to Torah Anytime…",
        failed: "Torah Anytime upload failed",
        review: "Torah Anytime upload needs review",
      } as Record<string, string>
    )[status] ?? "Torah Anytime upload pending"
  );
}
function shortsScreen() {
  const visible = shorts.items.filter(
    (s) => !s.processedAt && !["ignored", "removed"].includes(s.status),
  );
  const ignored = shorts.items.filter(
    (s) => !s.processedAt && s.status === "ignored",
  );
  return `<div class="eyebrow">Automatic imports</div><div class="heading"><div><h1>Shorts</h1><p class="subtitle">Last checked ${shorts.lastChecked ? esc(new Date(shorts.lastChecked).toLocaleString()) : "never"}${shorts.syncing ? " · Syncing…" : ""}</p></div><button class="primary" data-action="sync-shorts" ${shorts.syncing ? "disabled" : ""}>Sync now</button></div>
  ${shorts.lastError ? `<section class="card" role="alert">${esc(shorts.lastError)}</section>` : ""}
  ${shorts.progress ? `<p id="shorts-progress" class="subtitle" role="status" aria-live="polite">${esc(shorts.progress)}</p>` : ""}
  ${visible.length ? visible.map((s) => `<section class="card short-card"><div><h2>${esc(s.title)}</h2><p>${s.status === "metadata_pending" ? "Waiting for metadata" : esc(ingestionLabel(s.ingestion.status))}</p><small>${esc(new Date(s.publishedAt).toLocaleString())}</small>${s.status === "metadata_pending" && s.lastError ? `<p role="alert">${esc(s.lastError)}</p>` : ""}${s.ingestion.error ? `<p role="alert">${esc(s.ingestion.error)}</p>` : ""}</div><div class="short-actions">${s.status === "metadata_pending" ? `<button data-action="ignore-short" data-id="${esc(s.id)}">Ignore</button><small>Confirm this video is not a Short.</small>` : `${s.localPath && s.status === "downloaded" ? `<button data-action="reveal-short" data-id="${esc(s.id)}">Show in Finder</button>` : ""}${["failed", "review"].includes(s.ingestion.status) ? `<button data-action="retry-ingestion" data-id="${esc(s.id)}">${s.ingestion.status === "review" ? "Recheck upload" : "Retry Torah Anytime upload"}</button>` : ""}${["downloaded", "imported"].includes(s.status) ? `<button data-action="process-short" data-id="${esc(s.id)}">Mark processed</button>` : ""}`}</div></section>`).join("") : `<section class="card"><h2>${shorts.syncing ? "Checking YouTube uploads…" : shorts.lastError ? "Shorts sync needs attention" : "No Shorts to process"}</h2><p>Public vertical videos are checked automatically every 15 minutes while the app is running and imported directly into the Torah Anytime upload bucket. Videos are not downloaded to this Mac. Nothing is submitted. The first check covers the past seven days.</p></section>`}
  ${ignored.length ? `<section class="card"><h2>Manually confirmed not Shorts</h2><ul>${ignored.map((s) => `<li>${esc(s.title)} · ${esc(new Date(s.publishedAt).toLocaleString())}</li>`).join("")}</ul></section>` : ""}`;
}
let SERIES: Settings["series"];
const durationKeys = new Map<string, string>();
const durations = new Map<string, number>();
function durationLabel(id: string) {
  const duration = durations.get(id);
  if (duration === undefined) return "Length unavailable";
  const total = Math.round(duration);
  const seconds = String(total % 60).padStart(2, "0");
  const minutes = Math.floor(total / 60) % 60;
  const hours = Math.floor(total / 3600);
  return hours
    ? `${hours}:${String(minutes).padStart(2, "0")}:${seconds}`
    : `${minutes}:${seconds}`;
}
function loadDurations() {
  for (const id of durationKeys.keys()) {
    if (!state.episodes.some((e) => e.id === id)) {
      durationKeys.delete(id);
      durations.delete(id);
    }
  }
  for (const e of state.episodes) {
    const key = JSON.stringify([e.media.audio, e.media.video]);
    if (durationKeys.get(e.id) === key) continue;
    durationKeys.set(e.id, key);
    durations.delete(e.id);
    if (!e.media.audio && !e.media.video) continue;
    void invoke<number | null>("episode_duration", { id: e.id })
      .then((seconds) => {
        if (durationKeys.get(e.id) !== key) return;
        if (seconds !== null && Number.isFinite(seconds) && seconds > 0)
          durations.set(e.id, seconds);
        for (const slot of root.querySelectorAll<HTMLElement>(
          "[data-duration-id]",
        )) {
          if (slot.dataset.durationId === e.id)
            slot.textContent = durationLabel(e.id);
        }
      })
      .catch(() => {
        /* Keep the unavailable label if probing fails. */
      });
  }
}
const thumbnailUrls = new Map<string, string>();
const thumbnailKeys = new Map<string, string>();
function loadThumbnails() {
  for (const id of thumbnailKeys.keys()) {
    if (!state.episodes.some((e) => e.id === id && e.media.thumbnail)) {
      thumbnailKeys.delete(id);
      thumbnailUrls.delete(id);
    }
  }
  for (const e of state.episodes) {
    const media = e.media.thumbnail;
    if (!media) continue;
    const key = JSON.stringify(media);
    if (thumbnailKeys.get(e.id) === key) continue;
    thumbnailKeys.set(e.id, key);
    thumbnailUrls.delete(e.id);
    void invoke<string>("thumbnail_preview", { id: e.id })
      .then((url) => {
        if (thumbnailKeys.get(e.id) !== key) return;
        thumbnailUrls.set(e.id, url);
        for (const slot of root.querySelectorAll<HTMLElement>(
          "[data-thumbnail-id]",
        )) {
          if (slot.dataset.thumbnailId === e.id) showThumbnail(slot, url);
        }
      })
      .catch(() => {
        /* Keep the media icon when the local file is unavailable. */
      });
  }
}
function showThumbnail(slot: HTMLElement, url: string) {
  const fallback = slot.innerHTML;
  const image = new Image();
  image.alt = "";
  image.onerror = () => {
    slot.innerHTML = fallback;
  };
  image.src = url;
  slot.replaceChildren(image);
}
let noticeTimer: ReturnType<typeof setTimeout>;
let credentialStorage = { encryptedFile: false, locked: true };
let vaultBusy = false;
let vaultPromptOpen = false;
let vaultError = "";
let squarespaceBusy = false;
let squarespaceBrowser = false;
let squarespaceMessage = "";
const esc = (value: unknown) =>
  String(value ?? "").replace(
    /[&<>"']/g,
    (c) =>
      ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[
        c
      ] || c,
  );
const icons: Record<string, string> = {
  grid: '<rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/>',
  settings:
    '<path d="m12 3 2 3 4 .5.5 4L21 12l-2.5 2-.5 4-4 .5L12 21l-2-2.5-4-.5-.5-4L3 12l2.5-1.5.5-4L10 6z"/><circle cx="12" cy="12" r="3"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 5 5"/>',
  arrow: '<path d="m9 5 7 7-7 7"/>',
  back: '<path d="m14 5-7 7 7 7"/>',
  check: '<path d="m5 12 4 4L19 6"/>',
  clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
  upload: '<path d="M12 16V3m-5 5 5-5 5 5M4 16v5h16v-5"/>',
  info: '<circle cx="12" cy="12" r="9"/><path d="M12 11v6m0-10v.1"/>',
  audio:
    '<path d="M9 18V5l11-2v13M9 8l11-2"/><ellipse cx="6" cy="18" rx="3" ry="3"/><ellipse cx="17" cy="16" rx="3" ry="3"/>',
  video:
    '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m10 9 5 3-5 3z"/>',
  image:
    '<rect x="3" y="3" width="18" height="18" rx="2"/><circle cx="8" cy="8" r="1"/><path d="m3 17 6-6 4 4 3-3 5 5"/>',
  alert: '<path d="m12 3 10 18H2zM12 9v5m0 3v.1"/>',
  leaf: '<path d="M20 3C5 2 2 10 7 16s15 2 13-13ZM5 21 16 9"/>',
};
const icon = (name) =>
  `<svg viewBox="0 0 24 24" aria-hidden="true">${icons[name] || icons.info}</svg>`;
function notify(message) {
  document.querySelector("#notice")!.textContent = message;
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(
    () => (document.querySelector("#notice")!.textContent = ""),
    6000,
  );
}
function fatal(error) {
  notify(
    error.safeMessage ||
      error.message ||
      "The operation could not be completed.",
  );
}
function selected() {
  return state.episodes.find((e) => e.id === state.active);
}
function badge(status) {
  const type = /Failed|Review|Authentication|attention/.test(status)
    ? "error"
    : /Uploading|Synchronizing/.test(status)
      ? "blue"
      : /Waiting|pending|Draft|Preparation|Verification/.test(status)
        ? "warning"
        : "";
  return `<span class="pill ${type}"><span class="dot"></span>${esc(status)}</span>`;
}
function episodeStatus(e: EpisodeView) {
  const ops = Object.values(e.operations).filter((op): op is Operation => !!op);
  if (
    ops.some((o) =>
      ["Failed", "Authentication required", "Review required"].includes(
        o.status,
      ),
    )
  )
    return "Needs attention";
  if (ops.some((o) => ["Uploading", "Synchronizing"].includes(o.status)))
    return "In progress";
  if (
    e.operations.youtubeMetadata?.status === "Scheduled" &&
    e.operations.squarespace?.status === "Scheduled"
  )
    return "Scheduled";
  return "Preparation";
}
function formatDate(e: EpisodeView) {
  if (!e.date) return '<span class="meta">Not scheduled</span>';
  try {
    const instant = e.publishAt;
    if (!instant) throw new Error("Check publication time");
    return `${new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric", year: "numeric", timeZone: e.timezone }).format(new Date(instant))}<div class="meta">${esc(e.time)} · ${esc(e.timezone === "America/New_York" ? "Eastern Time" : e.timezone)}</div>`;
  } catch {
    return '<span class="danger-text">Check publication time</span>';
  }
}
function shell(content) {
  return `<div class="shell" ${vaultPromptOpen ? 'inert aria-hidden="true"' : ""}><aside class="sidebar"><div class="brand"><img class="brand-mark" src="${appIconUrl}" alt="" /><div><strong>Orlofsky</strong><small>PUBLISHING STUDIO</small></div></div><nav><button class="navbutton ${["episodes", "editor"].includes(state.screen) ? "active" : ""}" data-action="episodes">${icon("grid")}Episodes<span class="count">${state.episodes.length}</span></button><button class="navbutton ${state.screen === "shorts" ? "active" : ""}" data-action="shorts">${icon("grid")}Shorts${shortsIndicator()}</button><button class="navbutton ${state.screen === "settings" ? "active" : ""}" data-action="settings">${icon("settings")}Settings</button></nav><div class="side-label">YOUR SERIES</div>${Object.entries(
    SERIES,
  )
    .map(
      ([id, s]) =>
        `<button class="series-nav" data-action="filter" data-id="${id}"><span class="dot" style="--dot:${s.color}"></span>${esc(s.short)}</button>`,
    )
    .join(
      "",
    )}<div class="side-bottom"><div class="local-badge"><span class="dot"></span>Your Mac, your workspace</div>Episodes save to SQLite.<br>Keep the app open while uploading.</div></aside><main class="main"><header class="topbar"><span>Workspace <span style="color:#b4bbad"> / </span> ${state.screen === "editor" ? "Episode editor" : state.screen === "settings" ? "Settings" : state.screen === "shorts" ? "Shorts" : "Episodes"}</span><div><span id="save-indicator">${icon("check")} Saved to SQLite</span><span class="avatar">RO</span></div></header><div class="content">${credentialStorage.locked ? '<section class="card"><h2>Credential vault locked</h2><p>Background work is paused. Create or unlock your encrypted credential file in Settings.</p><button data-action="open-vault-prompt">Unlock credentials</button></section>' : ""}${content}</div></main></div>${vaultPromptOpen ? vaultDialog() : state.modal ? modal() : ""}`;
}
function filteredEpisodes() {
  return state.episodes
    .filter(
      (e) =>
        (state.filter === "all" ||
          state.filter === e.series ||
          (state.filter === "attention" &&
            episodeStatus(e) === "Needs attention") ||
          (state.filter === "scheduled" && episodeStatus(e) === "Scheduled")) &&
        `${e.title} ${e.number} ${SERIES[e.series].name}`
          .toLowerCase()
          .includes(state.query.toLowerCase()),
    )
    .sort((a, b) => b.createdAt.localeCompare(a.createdAt));
}
function updateEpisodeResults() {
  const results = root.querySelector<HTMLElement>("#episode-results");
  if (!results) return;
  const episodes = filteredEpisodes();
  results.innerHTML = episodeRows(episodes);
  const count = root.querySelector("#episode-count");
  if (count)
    count.textContent = `${episodes.length} episode${episodes.length === 1 ? "" : "s"}`;
  restoreThumbnails();
}
function restoreThumbnails() {
  for (const slot of root.querySelectorAll<HTMLElement>(
    "[data-thumbnail-id]",
  )) {
    const url = thumbnailUrls.get(slot.dataset.thumbnailId!);
    if (url) showThumbnail(slot, url);
  }
}
function dashboard() {
  const counts = {
    all: state.episodes.length,
    scheduled: state.episodes.filter((e) => episodeStatus(e) === "Scheduled")
      .length,
    progress: state.episodes.filter((e) => episodeStatus(e) === "In progress")
      .length,
    attention: state.episodes.filter(
      (e) => episodeStatus(e) === "Needs attention",
    ).length,
  };
  return `<div class="eyebrow">Your publishing workspace</div><div class="heading"><div><h1>Episodes</h1><p class="subtitle">One place to prepare, synchronize, and schedule your episodes.</p></div><button class="primary" data-action="new">${icon("plus")} New episode</button></div><div class="stats">${[
    ["Total episodes", counts.all, "Across your three series", "grid"],
    [
      "Scheduled",
      counts.scheduled,
      "Confirmed by all required platforms",
      "clock",
    ],
    ["In progress", counts.progress, "Uploads and synchronization", "upload"],
    [
      "Needs attention",
      counts.attention,
      "Operations requiring your review",
      "alert",
    ],
  ]
    .map(
      ([label, n, note, i]) =>
        `<div class="stat"><div class="stat-top">${label}<span class="stat-icon">${icon(i)}</span></div><div class="stat-number">${n}</div><div class="stat-note">${note}</div></div>`,
    )
    .join(
      "",
    )}</div><section class="panel"><div class="toolbar"><div class="tabs" role="group" aria-label="Filter episodes">${[
    ["all", "All episodes"],
    ["main", "Main podcast"],
    ["parsha", "Parsha in Five"],
    ["qa", "Q&A"],
    ["attention", "Needs attention"],
  ]
    .map(
      ([id, label]) =>
        `<button class="tab ${state.filter === id ? "active" : ""}" data-action="filter" data-id="${id}">${label}</button>`,
    )
    .join(
      "",
    )}</div><label class="search">${icon("search")}<input id="episode-search" type="search" aria-label="Search episodes" placeholder="Search episodes…" value="${esc(state.query)}"></label></div><div id="episode-results"></div><div class="table-footer"><span id="episode-count"></span><span>Changes save automatically</span></div></section><div class="footnote">${icon("leaf")} Less repetition. More time for the message.</div>`;
}
function episodeRows(episodes) {
  if (!episodes.length)
    return `<div class="empty"><div class="empty-icon">${icon("audio")}</div><h2>${state.episodes.length ? "No matching episodes" : "Every episode starts here"}</h2><p>${state.episodes.length ? "Try another series or search term." : "Start with an idea. Add your title, schedule, and media whenever they’re ready."}</p>${state.episodes.length ? "" : '<button class="primary" data-action="new">+ Create your first episode</button>'}</div>`;
  return `<div class="table-wrap"><table><thead><tr><th>EPISODE</th><th>SERIES</th><th>PUBLICATION</th><th>SYNC STATUS</th><th>TORAH ANYTIME</th><th><span class="sr-only">Open</span></th></tr></thead><tbody>${episodes.map((e) => `<tr><td><div class="episode-cell"><div class="thumb" data-thumbnail-id="${esc(e.id)}">${icon(e.series === "qa" ? "video" : "audio")}</div><div><button class="episode-link" data-action="open" data-id="${esc(e.id)}">${esc(e.title || "Untitled episode")}${e.number != null ? ` (Ep. ${esc(e.number)})` : ""}</button><div class="meta"><span data-duration-id="${esc(e.id)}">${durationLabel(e.id)}</span> · Edited ${new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric" }).format(new Date(e.updatedAt))}</div></div></div></td><td><span class="series-pill" style="--dot:${SERIES[e.series].color}">${esc(SERIES[e.series].short)}</span></td><td>${formatDate(e)}</td><td>${badge(episodeStatus(e))}</td><td>${badge(e.submitted ? "Submitted" : "Not submitted")}</td><td><button aria-label="Open ${esc(e.title || "untitled episode")}" data-action="open" data-id="${esc(e.id)}" style="border:0;padding:5px">${icon("arrow")}</button></td></tr>`).join("")}</tbody></table></div>`;
}
function input(label, name, value, type = "text", extra = "") {
  return `<label class="field ${extra}"><span>${label}</span><input data-field="${name}" type="${type}" value="${esc(value)}" ${type === "number" ? 'min="1" step="1"' : ""}></label>`;
}
function editor() {
  const e = selected();
  if (!e) {
    state.screen = "episodes";
    return dashboard();
  }
  const d = derived(e, state.settings);
  return `<button class="back" data-action="episodes">${icon("back")} All episodes</button><div class="heading"><div><div class="eyebrow">${esc(SERIES[e.series].name)}</div><h1 id="editor-heading">${esc(e.title || "Untitled episode")}</h1><p class="subtitle">Prepare in any order. Your changes save automatically.</p></div><span id="editor-status">${badge(episodeStatus(e))}</span></div><div class="editor-grid"><div><section class="card"><h2>Episode details</h2><div class="fields">${input("Episode title", "title", e.title, "text", "full")}${e.series === "main" ? input("Episode number", "number", e.number, "number") + '<p class="meta">Suggested from local records. Remote numbering is not yet verified.</p>' : ""}${e.series === "parsha" ? input("Parsha", "parsha", e.parsha) + input("Hebrew year", "year", e.year, "number") : ""}${input("Publication date", "date", e.date, "date")}${input("Publication time", "time", e.time, "time")}<label class="field full"><span>Publication timezone</span><select data-field="timezone">${["America/New_York", "America/Chicago", "America/Denver", "America/Los_Angeles", "Asia/Jerusalem", "Europe/London", "UTC"].map((z) => `<option ${e.timezone === z ? "selected" : ""}>${z}</option>`).join("")}</select><small id="schedule-preview">${schedulePreview(e)}</small></label></div></section><section class="card"><h2>Media files</h2><p>Select each file when it’s ready. YouTube and Drive uploads run independently once connected.</p>${uploadControl(e, "audio", "Podcast audio", "MP3 audio", ".mp3,audio/mpeg")}${uploadControl(e, "video", "Episode video", "Uploaded privately to YouTube and staged in Drive", "video/*")}${uploadControl(e, "thumbnail", "Episode thumbnail", "Staged in Drive and applied to YouTube", "image/jpeg,image/png")}<div class="meta">Media streams from disk. Local file references and resumable upload sessions survive app restarts.</div></section>${e.series === "main" ? `<section class="card"><h2>Sponsorship</h2><label class="field"><span>Sponsorship message</span><textarea data-field="sponsorship" placeholder="Add this episode’s dedication or sponsor…">${esc(e.sponsorship)}</textarea><small>Used separately for Squarespace. Also included in the generated video description unless you use an explicit override.</small></label></section>` : ""}<section class="card"><h2>Video description & URL</h2><label class="field"><span>Full show notes (YouTube and Torah Anytime)</span><textarea data-field="showNotes" rows="6">${esc(e.showNotes || "")}</textarea><small>Included in the generated video description. Never copied into Squarespace podcast fields or excerpts.</small></label><label class="field"><span>Full video description <button class="reset" data-action="reset-description" type="button">Use template</button></span><textarea id="description-field" data-field="descriptionOverride" rows="7">${esc(d.description)}</textarea><small>Editing creates an override that is retained when other fields change.</small></label><label class="field"><span>URL slug <button class="reset" data-action="reset-slug" type="button">Generate automatically</button></span><input id="slug-field" data-field="slugOverride" value="${esc(d.slug)}"></label><div class="section-label">Generated description preview</div><div class="preview" id="description-preview">${esc(d.description) || "Add a description template in Settings."}</div></section></div><div><section class="card"><h2>Platform activity</h2><p>Each destination tracks its own progress. Native schedules must be confirmed before an episode is marked scheduled.</p><div id="operations">${operations(e)}</div></section><section class="card"><h2>Episode links</h2><div id="remote-links">${remoteLinks(e)}</div></section><section class="card"><h2>Squarespace publishing</h2><div id="squarespace-plan">${squarespacePlan(e)}</div></section><section class="card"><h2>Remove local episode</h2><p>Removes this episode and its queued work, and permanently deletes its staged Drive video and thumbnail, including copies in Trash. Moves the selected local audio, video, and thumbnail files to this Mac’s Trash. Published posts are retained.</p><button data-action="remove-local" data-id="${esc(e.id)}">Remove from this Mac…</button></section><section class="card"><h2>Torah Anytime</h2><p>Review the prepared information before submitting. Your episode is never submitted automatically.</p><div id="torah-topic-fields">${torahEpisodeTopics(e)}</div><div id="submission-preview">${torahPreview(e)}</div></section></div></div>`;
}
function schedulePreview(e) {
  try {
    if (e.computed.scheduleError) throw new Error(e.computed.scheduleError);
    const iso = e.publishAt;
    return iso
      ? `Publication instant: ${esc(iso)} · Native platform confirmation pending`
      : "Choose a publication date.";
  } catch (error) {
    return `<span class="danger-text">${esc(error instanceof Error ? error.message : String(error))}</span>`;
  }
}
function uploadControl(
  e: EpisodeView,
  kind: string,
  title: string,
  help: string,
  _accept: string,
) {
  const media = e.media[kind];
  const notice = kind === "video" ? e.remote.youtube?.youtubeNotice : null;
  return `<div class="upload" data-drop-kind="${kind}" data-action="select-media" data-id="${kind}"><span class="upload-icon${kind === "thumbnail" && media ? " upload-thumbnail" : ""}"${kind === "thumbnail" && media ? ` data-thumbnail-id="${esc(e.id)}"` : ""}>${icon(kind === "thumbnail" ? "image" : kind)}</span><div class="upload-text"><strong>${title}</strong><small>${media ? `${esc(media.name)} · ${Number(media.size).toLocaleString()} bytes` : help}</small></div><button class="file-button" data-action="select-media" data-id="${kind}">${media ? "Select / replace" : "Choose file"}</button><small class="drop-hint">Drop a file here${kind === "video" && e.remote.youtube ? " · Replacing uploads a new YouTube video and deletes the old one only if it is still scheduled, after verification. Public and unscheduled videos are kept. The URL changes." : ""}</small>${notice ? `<small role="status">${esc(notice)}</small>` : ""}</div>`;
}
function squarespacePlan(e: EpisodeView) {
  const p = e.squarespace;
  if (!p)
    return "<p>Reopen the current desktop app to load the duplication plan.</p>";
  return `<p id="squarespace-auth-status" role="status">${esc(squarespaceMessage)}</p><span id="squarespace-auth-controls">${squarespaceBusy ? '<button data-action="cancel-squarespace">Cancel connection check</button>' : ""}</span><p>Duplicate ${p.templateId ? `template ${esc(p.templateId)}` : "the latest published post"}.${e.remote.squarespace ? ` Saved duplicate ID: ${esc(e.remote.squarespace.id)}.` : ""} Posts are created or updated automatically once the required information and uploads are ready. Published posts keep their publication time and status.</p><div class="preview">Title: ${esc(p.title)}
YouTube ID: ${esc(p.videoId || "Waiting for upload")}
Audio link: ${esc(p.audioUrl || "Waiting for upload")}
Audio title: ${esc(p.audioTitle)}
Podcast title: ${esc(p.title)}
File size: ${esc(p.fileSize || "Waiting for upload")}
URL slug: ${esc(p.slug)}
Thumbnail: ${esc(p.thumbnailName)}
Save: ${e.remote.squarespace?.published ? "Update published post; keep original publication time" : "Schedule new posts; preserve publication time for posts already published"}${!e.remote.squarespace?.published && p.publishAt ? " — publication " + esc(p.publishAt) : ""}</div>${p.podcastSummary !== null ? `<h3>Squarespace podcast summary / episode notes</h3><div class="preview">${esc(p.podcastSummary)}</div><h3>Squarespace excerpt</h3><div class="preview">${esc(p.excerpt)}</div><p>Replace only the Content sponsorship section with: ${esc(p.contentSponsorship)}. Preserve the footer below it.</p>` : "<p>Keep the duplicated podcast summary, notes, subtitle, and excerpt. No podcast episode number is added.</p>"}<ul>${p.preserve.map((v) => `<li>${esc(v)}</li>`).join("")}</ul>${p.blockers.length ? `<p>${p.blockers.map(esc).join("<br>")}</p>` : ""}<p>Once ready, this automatically duplicates an existing post or updates this episode’s saved duplicate, replaces its thumbnail, and updates its Squarespace description. Published posts stay published at their original time; other posts are scheduled for the selected date and time.</p>${e.remote.squarespace ? '<button data-action="inspect-squarespace-schedule">Check saved schedule</button><p id="squarespace-schedule-readback" aria-live="polite"></p>' : ""}<button data-action="inspect-squarespace" data-id="${esc(e.series)}">Inspect current Squarespace template</button><p>Inspection only reads an existing post and saves its layout locally for mapping. It does not duplicate, save, or publish remotely.</p>`;
}
function operations(e) {
  const keys = [
    ...Object.keys(OP_NAMES),
    ...Object.keys(e.operations).filter((k) => !OP_NAMES[k]),
  ];
  return keys
    .filter((key) => key !== "driveVideoCleanup")
    .map((key) => {
      const op = e.operations[key] || { status: "Not started" };
      const review = REVIEW_RESUME[key];
      const reviewControls =
        op.status === "Review required"
          ? review
            ? `<p>Automatic retry is paused until you check the remote destination.</p><p class="meta">${esc(review.hint)}</p><button data-action="resume-review-reconcile" data-id="${esc(key)}">${esc(review.reconcile)}</button> <button data-action="resume-review-retry" data-id="${esc(key)}">${esc(review.retry)}</button>`
            : "<p>Inspect the destination before any restart. In-app review recovery for this operation is not available yet.</p>"
          : "";
      return `<div class="op"><div class="op-top"><span>${esc(OP_NAMES[key] || key.replace("Sharing", " sharing"))}</span>${badge(op.status === "Failed" && /readback|schedule is not verified|series could not be verified/.test(op.message || "") ? "Verification needed" : op.status)}</div>${op.message ? `<p>${esc(op.message)}</p>` : ""}${["Uploading", "Synchronizing"].includes(op.status) ? `<progress value="${op.progress || 0}" max="100" aria-label="${esc(OP_NAMES[key] || key)} progress"></progress>` : ""}${["Failed", "Authentication required", "Lecture saved"].includes(op.status) ? `<button data-action="retry" data-id="${esc(key)}">${key === "squarespace" ? "Verify connection & retry" : "Retry operation"}</button>` : ""}${reviewControls}${["youtubeMetadata", "squarespace", "torahSubmit"].includes(key) && e.operations[key] ? `<button data-action="check-remote-status" data-id="${esc(key)}">Check remote status</button>` : ""}</div>`;
    })
    .join("");
}
function remoteLinks(e) {
  const d = derived(e, state.settings);
  const links = [
    ["Tracked audio", d.suggestedAudioUrl || d.audioUrl],
    ["YouTube", d.youtubeUrl],
    ["Squarespace post", e.remote.squarespace?.url],
    ["Drive video", e.remote.driveVideo?.url],
    ["Drive thumbnail", e.remote.driveThumbnail?.url],
  ];
  return (
    links
      .map(
        ([name, url]) =>
          `<div class="meta">${name}</div>${name === "Drive video" && e.remote.driveVideo?.deletedAt ? '<span class="url">Drive staging file no longer available</span>' : safeLink(url)}${name === "Tracked audio" && url && url !== d.audioUrl ? `<p class="meta">${d.audioUrl ? "Filename update pending. Currently uploaded audio:" : "Waiting for audio upload."}</p>${d.audioUrl ? safeLink(d.audioUrl) : ""}` : ""}`,
      )
      .join("") +
    (() => {
      const tracked = e.remote.audio?.objectName;
      const expected = d.objectName;
      const pathDrift =
        tracked && tracked !== expected
          ? `<p class="danger-text">Title changed: tracked path is “${esc(tracked)}”, but the current title expects “${esc(expected)}”. The app copies to the new path via <strong>Audio filename</strong>, then deletes the old name after <strong>Backblaze original file cleanup</strong>. Neither name may appear until those rows finish.</p>`
          : "";
      const verifyBtn = e.remote.audio
        ? '<button data-action="recheck-backblaze" data-id="audio">Verify audio URL</button><p class="meta">Downloads the resulting MP3 URL and checks HTTP 200, MP3 content, and the expected file size.</p>'
        : "";
      return `<div class="meta">Audio size</div><span class="url">${e.media.audio ? e.media.audio.size.toLocaleString() + " bytes" : "No audio selected"}</span><div class="meta">Current title path (search in B2)</div><span class="url">${esc(expected)}</span>${tracked ? `<div class="meta">Tracked path (saved in this Mac)</div><span class="url">${esc(tracked)}</span><div class="meta">Backblaze file ID</div><span class="url">${esc(e.remote.audio.id)}</span>` : ""}<div class="meta">Series bucket (Settings)</div><span class="url">${esc(state.settings.series[e.series]?.bucket || "—")}</span><div class="meta">MP3 filename only</div><span class="url">${esc(d.filename)}</span><div class="meta">Public URL prefix</div><span class="url">${esc(d.suggestedAudioUrl)}</span>${pathDrift}${verifyBtn}`;
    })()
  );
}
function safeLink(url) {
  if (!url) return '<span class="url">Not available yet</span>';
  try {
    if (new URL(url).protocol !== "https:")
      return '<span class="url">Invalid resource URL</span>';
  } catch {
    return '<span class="url">Invalid resource URL</span>';
  }
  return `<a class="url" href="${esc(url)}" target="_blank" rel="noopener noreferrer">${esc(url)} ↗</a>`;
}
const defaultTorahConfig: TorahConfig = {
  speaker: 256,
  series: null,
  category: 102,
  subcategory: null,
  language: 1,
  projects: [1],
  shouldApplyWatermark: true,
  shouldBeHd: false,
  shouldSkipIntro: false,
};
function readTorahConfig(series: string): TorahConfig {
  const raw = state.settings.series[series].torahConfig.trim();
  const value = raw ? JSON.parse(raw) : {};
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new Error("Torah Anytime configuration must be a JSON object.");
  return {
    ...defaultTorahConfig,
    ...(series === "qa" ? { series: 937 } : {}),
    ...value,
    category: value.category || (series === "parsha" ? 23 : 102),
  };
}
function topicName(id: number | null | undefined) {
  return (
    torahTopics.find((t) => t.id === id)?.name ||
    (id ? `Saved topic #${id} (not in catalog)` : "Not selected")
  );
}
function subtopicName(topic: number, sub: number | null | undefined) {
  return (
    torahTopics.find((t) => t.id === topic)?.subtopics.find((s) => s.id === sub)
      ?.name || (sub ? `Saved subtopic #${sub} (not in catalog)` : "None")
  );
}
function taxonomyOptions(
  items: { id: number; name: string }[],
  selected: number | null,
  placeholder: string,
) {
  return `<option value="" ${selected ? "" : "selected"}>${esc(placeholder)}</option>${selected && !items.some((t) => t.id === selected) ? `<option value="${selected}" selected>Saved ID #${selected} — choose a current value</option>` : ""}${[
    ...items,
  ]
    .sort((a, b) => a.name.localeCompare(b.name))
    .map(
      (t) =>
        `<option value="${t.id}" ${t.id === selected ? "selected" : ""}>${esc(t.name)}</option>`,
    )
    .join("")}`;
}
function guessParsha(e: EpisodeView): number | null {
  const normalize = (s: string) =>
    s
      .toLowerCase()
      .replace(/['’‘`״׳]/g, "")
      .replace(/[^a-z0-9א-ת]+/g, " ")
      .trim();
  const text = ` ${normalize(e.parsha.trim() || e.title)} `;
  const aliases = parshaAliases as Record<string, string[]>;
  let hits = (torahTopics.find((t) => t.id === 23)?.subtopics || [])
    .filter((sub) =>
      [...(aliases[sub.id] || []), sub.name].some((alias) =>
        text.includes(` ${normalize(alias)} `),
      ),
    )
    .map((sub) => sub.id);
  for (const [combined, a, b] of [
    [224, 66, 67],
    [222, 71, 72],
    [100003, 73, 74],
    [223, 76, 77],
    [100082, 95, 96],
  ]) {
    if (hits.includes(combined))
      hits = hits.filter((id) => id !== a && id !== b);
  }
  return hits.length === 1 ? hits[0] : null;
}
function episodeTorahConfig(e: EpisodeView): TorahConfig {
  const config = readTorahConfig(e.series);
  if (e.torahCategory != null)
    return {
      ...config,
      category: e.torahCategory,
      subcategory: e.torahSubcategory ?? null,
    };
  if (config.category === 23 && config.subcategory == null)
    config.subcategory = guessParsha(e);
  return config;
}
function torahEpisodeTopics(e: EpisodeView) {
  let defaults: TorahConfig;
  try {
    defaults = readTorahConfig(e.series);
  } catch {
    return "<p>Fix the Torah Anytime configuration JSON in Settings to select a topic.</p>";
  }
  const inherited = e.torahCategory == null;
  const category = e.torahCategory ?? defaults.category;
  const subcategory = inherited
    ? episodeTorahConfig(e).subcategory
    : e.torahSubcategory;
  const children = torahTopics.find((t) => t.id === category)?.subtopics || [];
  return `<label class="field"><span>Torah Anytime topic</span><select aria-label="Torah Anytime topic" data-torah-topic>${taxonomyOptions(torahTopics, e.torahCategory ?? null, `Use series default — ${topicName(defaults.category)}`)}</select></label><label class="field"><span>Torah Anytime subtopic</span><select aria-label="Torah Anytime subtopic" data-torah-subtopic ${inherited || !children.length ? "disabled" : ""}>${inherited ? `<option>${esc(subtopicName(category, subcategory))} (automatic)</option>` : taxonomyOptions(children, subcategory ?? null, children.length ? "No subtopic" : "No subtopics for this topic")}</select></label><p>Select a topic to override the series default for this episode. Topic changes clear the previous subtopic. Submission saves the reviewed IDs in its immutable snapshot.</p>`;
}
function torahDefaults(series: string) {
  let config: TorahConfig;
  try {
    config = readTorahConfig(series);
  } catch {
    return `<div id="torah-defaults-${esc(series)}"><p>Fix the advanced Torah Anytime JSON below to edit its topic defaults.</p></div>`;
  }
  const children =
    torahTopics.find((t) => t.id === config.category)?.subtopics || [];
  return `<div class="field full" id="torah-defaults-${esc(series)}"><h3>Torah Anytime defaults</h3><label class="field"><span>Default topic</span><select data-torah-default-topic data-series="${esc(series)}">${taxonomyOptions(torahTopics, config.category || null, "Choose a topic")}</select></label><label class="field"><span>Default subtopic</span><select data-torah-default-subtopic data-series="${esc(series)}" ${!children.length ? "disabled" : ""}>${taxonomyOptions(children, config.subcategory, children.length ? "No subtopic" : "No subtopics for this topic")}</select></label><label class="field"><span>Torah Anytime speaker ID</span><input type="number" min="1" data-torah-default-field="speaker" data-series="${esc(series)}" value="${config.speaker || ""}"></label><label class="field"><span>Torah Anytime series</span><select data-torah-default-field="series" data-series="${esc(series)}"><option value="" ${config.series == null ? "selected" : ""}>No series</option><option value="937" ${config.series === 937 ? "selected" : ""}>Q&amp;A Series (937)</option>${config.series != null && config.series !== 937 ? `<option value="${config.series}" selected>Series ${config.series}</option>` : ""}</select></label><label class="field"><span>Torah Anytime language ID</span><input type="number" min="1" data-torah-default-field="language" data-series="${esc(series)}" value="${config.language}"></label></div>`;
}
function torahPreview(e: EpisodeView) {
  const preview = e.torah;
  const reviewed =
    e.torahSubmission?.stage === "Submitted"
      ? undefined
      : e.torahSubmission?.snapshot;
  let config: TorahConfig | undefined;
  try {
    config = reviewed?.config || episodeTorahConfig(e);
  } catch {
    /* Readiness preview explains missing configuration. */
  }
  const shown = reviewed
    ? {
        title: reviewed.title,
        description: reviewed.description,
        publication: reviewed.publication,
      }
    : preview;
  return `<p>${reviewed ? "Authorized submission snapshot" : "Prepared for review"}</p>${config ? `<p>Speaker: ${config.speaker}<br>Series: ${config.series === 937 ? "Q&amp;A Series (937)" : (config.series ?? "None")}<br>Topic: ${esc(topicName(config.category))}<br>Subtopic: ${esc(subtopicName(config.category, config.subcategory))}</p>` : ""}<div class="preview">${esc(shown.title)}\n${esc(shown.description)}\n\n${shown.publication ? esc(shown.publication) : "No schedule set: submit for immediate processing"}</div><p>Ingestion: ${e.remote.torahUpload?.verified ? "Complete" : e.operations.torahIngest?.status || "Waiting for Drive video"}<br>Submission: ${esc(preview.stage)}${preview.lectureId ? "<br>Lecture ID: " + esc(preview.lectureId) : ""}</p>${preview.changedFields.length ? '<p class="danger-text">' + (e.torahSubmission?.stage === "Submitted" ? "Edits awaiting submission: " : "Changes after authorization: ") + esc(preview.changedFields.join(", ")) + ". No automatic resubmission.</p>" : ""}${preview.reasons.map((reason) => "<p>" + esc(reason) + "</p>").join("")}<button class="primary" data-action="submit-torah" ${preview.ready ? "" : "disabled"}>Submit to Torah Anytime</button><p>Only this action authorizes lecture creation or replacement and the final publish request. The reviewed metadata is saved at the time you click.</p><p>The existing Drive files are reused. Once the video is imported, title, description, and thumbnail edits update this preview. Click Submit to Torah Anytime to replace the video on the existing lecture.</p>`;
}
function settingsScreen() {
  const settings = state.settings;
  return `<div class="eyebrow">Your desktop workspace</div><div class="heading"><div><h1>Settings</h1><p class="subtitle">SQLite stores your workspace. Your selected credential store protects passwords and tokens.</p></div></div><div class="settings-grid">${vaultControls()}<section class="card"><h2>Google accounts</h2><label class="field"><span>Required YouTube channel ID or @handle</span><input data-setting="youtubeChannelId" value="${esc(settings.youtubeChannelId || "")}" placeholder="@RabbiOrlofsky"></label><p>Uploads and updates stop unless the authorized channel matches this channel. Reconnect YouTube and select the intended channel or Brand Account. Existing videos stay on their original channel.</p><label class="field"><span>Desktop OAuth client ID</span><input data-setting="googleClientId" value="${esc(settings.googleClientId)}"></label><label class="field"><span>Drive staging folder ID</span><input data-setting="driveFolder" value="${esc(settings.driveFolder)}"></label>${credentialInput("Google desktop client secret", "google-client-secret")}${["youtube", "drive"].map((account) => `<h3>${account === "youtube" ? "YouTube" : "Google Drive"}</h3><p>${esc(settings.accounts[account] || "Not connected")}</p><div class="button-row"><button data-action="connect" data-id="${account}">Connect in system browser</button><button data-action="test" data-id="${account}">Test connection</button></div>`).join("")}<p>Uses PKCE with a temporary loopback callback. Access and refresh tokens stay in your selected credential store.</p></section><section class="card"><h2>Backblaze B2</h2>${credentialInput("Application key ID", "b2-key-id")}${credentialInput("Application key", "b2-application-key")}<button data-action="test" data-id="backblaze">Test authorization</button><p>Uploads stream from disk. Filename changes use server-side copy. After a rename, the new copy is verified and saved before the original file version is deleted. Cleanup failures have a separate retry operation.</p></section><section class="card" id="squarespace-settings"><h2>Squarespace 7.0</h2><p id="squarespace-status" role="status">${esc(squarespaceMessage || settings.accounts.squarespace || "No verified Squarespace connection")}</p><div class="button-row">${squarespaceButtons()}</div><p>A dedicated Chrome window opens for Continue with Google. Authentication is marked complete only after overlapping browser/API requests and a final backend check pass. The session is saved in your credential store; the login window then closes.</p><p>Keep Squarespace open in your regular browser too when testing, so you can check that both remain usable. This test verifies read-only collection access. Posts are scheduled automatically from the episode editor when ready.</p><button data-action="forget-credential" data-id="squarespace-auth" ${squarespaceBusy ? "disabled" : ""}>Forget saved connection</button><details><summary>Manual session fallback</summary>${credentialInput("Session cookie header", "squarespace-session")}${credentialInput("CSRF crumb", "squarespace-crumb")}<p>These values alone do not pass the simultaneous-use requirement. Use Connect Squarespace to complete verification.</p></details><button data-action="link" data-id="https://rabbiorlofsky.squarespace.com/config/pages">Open Squarespace admin</button></section><section class="card"><h2>Torah Anytime</h2>${credentialInput("Username (email)", "torah-email")}${credentialInput("Password", "torah-password")}<div class="button-row"><button data-action="test" data-id="torah">Sign in &amp; test connection</button><button data-action="forget-credential" data-id="torah-token">Forget saved session</button></div><p>Sign-in exchanges your saved credentials for a bearer token, also stored in your credential store. The connection test only reads upload status; it never submits a lecture.</p><p>Private script and saved Upload Media page reviewed. Description uses desc, scheduling uses publish_by_date, and date_recorded uses the local publication date. The Drive video is ingested automatically once sharing is ready. Lecture creation and /publish require Submit in the episode editor. Scheduled submissions require native schedule readback before /publish.</p></section></div><div class="section-label">Series configuration</div>${Object.entries(
    SERIES,
  )
    .map(
      ([id, c]) =>
        `<section class="card"><h2>${esc(c.name)}</h2><div class="fields">${settingInput("Backblaze bucket", id, "bucket", c.bucket)}${settingInput("Destination directory", id, "directory", c.directory)}${settingInput("Tracked URL prefix", id, "prefix", c.prefix, "full")}${settingInput("Squarespace collection ID", id, "collectionId", c.collectionId)}${settingInput("Squarespace template ID (optional override)", id, "templateId", c.templateId)}${settingInput("Videographer credit (main Squarespace blurb)", id, "videographerCredit", c.videographerCredit || "", "full")}${settingInput("YouTube playlist ID", id, "playlistId", c.playlistId)}${settingInput("Drive folder ID (series override)", id, "driveFolder", c.driveFolder)}<label class="field full"><span>Description template</span><textarea data-series="${id}" data-config="descriptionTemplate">${esc(c.descriptionTemplate)}</textarea><small>Placeholders: {title}, {number}, {parsha}, {year}.</small></label>${torahDefaults(id)}<label class="field full"><span>Advanced Torah Anytime configuration (JSON)</span><textarea data-series="${id}" data-config="torahConfig">${esc(c.torahConfig)}</textarea></label></div></section>`,
    )
    .join(
      "",
    )}<section class="card"><h2>Sync diagnostics</h2><p>Export recent episode and Shorts sync stages, discovery decisions, and provider status checks to investigate stalled operations. Credentials and raw provider responses are excluded.</p><button data-action="export-diagnostics">Export sync diagnostics</button></section><section class="card"><h2>Workspace backup</h2><p>Export episode metadata, file references, remote IDs, and series configuration. Credentials and upload session URLs are excluded.</p><button data-action="export">Export workspace</button></section>`;
}
function vaultPasswordForm(id: string) {
  return `<form id="${id}"><label class="field"><span>Vault password</span><input type="password" name="vaultPassword" autocomplete="${credentialStorage.encryptedFile ? "current-password" : "new-password"}" required autofocus></label>${credentialStorage.encryptedFile ? "" : '<label class="field"><span>Confirm password</span><input type="password" name="vaultConfirm" autocomplete="new-password" required></label><p>Enter service credentials or reconnect after creating the file.</p>'}<p class="vault-error danger-text" role="alert">${esc(vaultError)}</p><button type="submit" ${vaultBusy ? "disabled" : ""}>${vaultBusy ? "Unlocking…" : credentialStorage.encryptedFile ? "Unlock vault" : "Create encrypted vault"}</button></form>`;
}
function vaultDialog() {
  return `<div class="modal-backdrop"><section class="modal vault-dialog" role="dialog" aria-modal="true" aria-labelledby="vault-dialog-title"><h2 id="vault-dialog-title">${credentialStorage.encryptedFile ? "Unlock credentials" : "Set up encrypted credentials"}</h2><p>Enter your password once for this app session. Background work waits until the encrypted file is unlocked.</p>${vaultPasswordForm("vault-unlock-prompt-form")}<button data-action="skip-vault-unlock" ${vaultBusy ? "disabled" : ""}>Work offline</button></section></div>`;
}
function vaultControls() {
  if (credentialStorage.encryptedFile && !credentialStorage.locked)
    return `<section class="card"><h2>Credential storage</h2><p>Encrypted file unlocked for this app session. No OS credential prompts are needed.</p><button data-action="lock-vault">Lock credentials</button><p>The vault locks when you quit. Existing Chrome profiles keep their own browser login data.</p></section>`;
  return `<section class="card"><h2>Credential storage</h2><p>${credentialStorage.encryptedFile ? "Unlock your encrypted credential file once for this app session." : "Create your encrypted credential file. Choose a password of at least 12 characters; it cannot be recovered."}</p>${vaultPromptOpen ? "<p>Use the password dialog to continue.</p>" : vaultPasswordForm("vault-form")}</section>`;
}
async function ensureSquarespaceConnection() {
  squarespaceMessage = "Verifying Squarespace before continuing…";
  squarespaceBusy = true;
  squarespaceBrowser = true;
  updateSquarespaceControls();
  try {
    squarespaceMessage = await invoke<string>("ensure_squarespace_connection");
    state.settings = await invoke<Settings>("get_settings");
    SERIES = state.settings.series;
  } finally {
    squarespaceBusy = false;
    squarespaceBrowser = false;
    updateSquarespaceControls();
  }
}
function squarespaceButtons() {
  return `<button data-action="connect-squarespace" ${squarespaceBusy ? "disabled" : ""}>Connect Squarespace</button><button data-action="reconnect-squarespace" ${squarespaceBusy ? "disabled" : ""}>Reconnect</button><button data-action="test-squarespace" ${squarespaceBusy ? "disabled" : ""}>Test connection</button><button data-action="simultaneous-squarespace" ${squarespaceBusy ? "disabled" : ""}>Test simultaneous use</button><button data-action="cancel-squarespace" ${squarespaceBusy && squarespaceBrowser ? "" : "hidden"}>Cancel sign-in</button>`;
}
function updateSquarespaceControls() {
  const episodeStatus = document.querySelector<HTMLElement>(
    "#squarespace-auth-status",
  );
  if (episodeStatus) episodeStatus.textContent = squarespaceMessage;
  const controls = document.querySelector("#squarespace-auth-controls");
  if (controls)
    controls.innerHTML = squarespaceBusy
      ? '<button data-action="cancel-squarespace">Cancel connection check</button>'
      : "";
  const card = document.querySelector("#squarespace-settings");
  if (!card) return;
  card.querySelector(".button-row")!.innerHTML = squarespaceButtons();
  card.querySelector("#squarespace-status")!.textContent =
    squarespaceMessage ||
    state.settings.accounts.squarespace ||
    "No verified Squarespace connection";
}
function credentialInput(label: string, name: string) {
  return `<form class="credential-form" data-credential="${name}"><label class="field"><span>${label}</span><input type="password" name="credential" autocomplete="off" placeholder="Enter to replace the saved value" required></label><div class="button-row"><button type="submit">Save credential</button><button type="button" data-action="forget-credential" data-id="${name}">Forget</button></div><p class="credential-status" data-slot="${name}">Checking credential storage…</p></form>`;
}
function settingInput(label, id, key, value, extra = "") {
  return `<label class="field ${extra}"><span>${label}</span><input data-series="${id}" data-config="${key}" value="${esc(value)}"></label>`;
}
function modal() {
  return `<div class="modal-backdrop"><section class="modal" role="dialog" aria-modal="true" aria-labelledby="modal-title"><h2 id="modal-title">Create an episode</h2><p class="subtitle">Choose a series. You can add details and media later.</p>${Object.entries(
    SERIES,
  )
    .map(
      ([id, s]) =>
        `<button class="series-choice" data-action="create" data-id="${id}"><span class="dot" style="--dot:${s.color}"></span><span>${esc(s.name)}<small>${id === "main" ? "Numbered episodes · with sponsorship" : id === "parsha" ? "A parsha, a year, and five minutes" : "A question worth exploring"}</small></span>${icon("arrow")}</button>`,
    )
    .join(
      "",
    )}<button class="modal-close" data-action="close-modal">Cancel</button></section></div>`;
}
function render() {
  loadThumbnails();
  loadDurations();
  root.innerHTML = shell(
    state.screen === "editor"
      ? editor()
      : state.screen === "settings"
        ? settingsScreen()
        : state.screen === "shorts"
          ? shortsScreen()
          : dashboard(),
  );
  if (state.screen === "episodes") updateEpisodeResults();
  else restoreThumbnails();
  if (vaultPromptOpen)
    root.querySelector<HTMLInputElement>(".vault-dialog input")?.focus();
  else if (state.modal)
    root.querySelector<HTMLButtonElement>(".series-choice")?.focus();
}

async function refresh(preserveInputs = false) {
  state.episodes = await invoke<EpisodeView[]>("list_episodes");
  if (!preserveInputs) {
    render();
    return;
  }
  const e = selected();
  if (state.screen !== "editor" || !e) return;
  document.querySelector("#operations")!.innerHTML = operations(e);
  document.querySelector("#editor-status")!.innerHTML = badge(episodeStatus(e));
  document.querySelector("#remote-links")!.innerHTML = remoteLinks(e);
  document.querySelector("#squarespace-plan")!.innerHTML = squarespacePlan(e);
  document.querySelector("#submission-preview")!.innerHTML = torahPreview(e);
}
let pendingSaves = Promise.resolve();
function edit(field: string, value: string | null) {
  let typed: unknown = value;
  if (["number", "year"].includes(field))
    typed = value === "" ? null : Number(value);
  saveEpisodePatch({ [field]: typed }, field);
}
function saveEpisodePatch(patch: Record<string, unknown>, field = "") {
  const id = state.active;
  if (!id) return;
  state.saved = false;
  document.querySelector("#save-indicator")!.textContent = "Saving…";
  pendingSaves = pendingSaves
    .then(async () => {
      const saved = await invoke<EpisodeView>("update_episode", {
        id,
        patch,
      });
      const index = state.episodes.findIndex((e) => e.id === id);
      state.episodes[index] = saved;
      if (state.active !== id || state.screen !== "editor") return;
      document.querySelector("#editor-heading")!.textContent =
        saved.title || "Untitled episode";
      document.querySelector("#description-preview")!.textContent =
        saved.computed.description || "Add a description template in Settings.";
      if (field !== "descriptionOverride")
        (
          document.querySelector("#description-field") as HTMLTextAreaElement
        ).value = saved.computed.description;
      if (field !== "slugOverride")
        (document.querySelector("#slug-field") as HTMLInputElement).value =
          saved.computed.slug;
      document.querySelector("#schedule-preview")!.innerHTML =
        schedulePreview(saved);
      document.querySelector("#remote-links")!.innerHTML = remoteLinks(saved);
      document.querySelector("#squarespace-plan")!.innerHTML =
        squarespacePlan(saved);
      document.querySelector("#torah-topic-fields")!.innerHTML =
        torahEpisodeTopics(saved);
      document.querySelector("#submission-preview")!.innerHTML =
        torahPreview(saved);
      state.saved = true;
      document.querySelector("#save-indicator")!.textContent =
        "Saved to SQLite";
    })
    .catch((error) => {
      state.saved = false;
      notify(String(error));
      document.querySelector("#save-indicator")!.textContent = "Save failed";
    });
}
root.addEventListener("click", async (event) => {
  const target = event.target as HTMLElement;
  const anchor = target.closest("a");
  if (anchor) {
    event.preventDefault();
    if (anchor.getAttribute("href")?.startsWith("https://"))
      invoke("open_link", { url: anchor.href }).catch((error) =>
        notify(String(error)),
      );
  }
  const button = target.closest<HTMLElement>("[data-action]");
  if (!button) return;
  event.preventDefault();
  const { action, id } = button.dataset;
  if (button.hasAttribute("disabled")) return;
  if (action === "submit-torah") button.setAttribute("disabled", "");
  try {
    await pendingSettingsSaves;
    if (
      settingsSaveError &&
      ["submit-torah", "connect", "test", "create"].includes(action || "")
    )
      throw new Error("Resolve the Settings save error before continuing.");
    if (action === "open-vault-prompt") {
      vaultPromptOpen = true;
      vaultError = "";
      render();
    } else if (action === "skip-vault-unlock") {
      if (!vaultBusy) {
        vaultPromptOpen = false;
        vaultError = "";
        render();
      }
    } else if (action === "inspect-squarespace") {
      button.setAttribute("disabled", "");
      try {
        notify(
          await invoke<string>("inspect_squarespace_template", { series: id }),
        );
      } finally {
        button.removeAttribute("disabled");
      }
    } else if (action === "lock-vault") {
      await invoke("lock_credential_vault");
      credentialStorage = await invoke("credential_storage_status");
      vaultPromptOpen = true;
      vaultError = "";
      render();
      notify("Credential vault locked. New background operations are paused.");
    } else if (action === "remove-local") {
      button.parentElement!.innerHTML = `<h2>Remove this episode locally?</h2><p>This permanently deletes the staged video and thumbnail from Google Drive, including copies in Trash, then removes the local episode and queued jobs. The selected local audio, video, and thumbnail files will be moved to this Mac’s Trash, where you can recover them. Published posts remain. Drive deletion cannot be undone. If cleanup fails, retry removal; background work stays paused.</p><button data-action="confirm-remove-local" data-id="${esc(id)}">Remove local episode</button><button data-action="cancel-remove-local">Keep episode</button>`;
    } else if (action === "cancel-remove-local") {
      render();
    } else if (action === "confirm-remove-local") {
      await pendingSaves;
      await invoke("remove_episode_local", { id });
      state.episodes = state.episodes.filter((e) => e.id !== id);
      state.active = null;
      state.screen = "episodes";
      render();
      notify(
        "Episode removed and local files moved to Trash. Drive video and thumbnail permanently deleted.",
      );
    } else if (action === "new") {
      state.modal = true;
      render();
    } else if (action === "close-modal") {
      state.modal = false;
      render();
    } else if (action === "create") {
      await pendingSaves;
      const e = await invoke<EpisodeView>("create_episode", { series: id });
      state.episodes.unshift(e);
      state.active = e.id;
      state.screen = "editor";
      state.modal = false;
      render();
    } else if (action === "open") {
      await pendingSaves;
      state.active = id!;
      state.screen = "editor";
      render();
    } else if (action === "sync-shorts") {
      await invoke("sync_shorts");
      await refreshShorts();
      notify("Shorts sync requested.");
    } else if (
      [
        "ignore-short",
        "reveal-short",
        "process-short",
        "retry-ingestion",
      ].includes(action ?? "")
    ) {
      await invoke("update_short", {
        id,
        action:
          action === "ignore-short"
            ? "ignore"
            : action === "reveal-short"
              ? "reveal"
              : action === "process-short"
                ? "processed"
                : "retry-ingestion",
      });
      await refreshShorts();
    } else if (
      action === "episodes" ||
      action === "settings" ||
      action === "shorts"
    ) {
      await pendingSaves;
      state.screen = action;
      state.filter = "all";
      state.query = "";
      if (action === "settings") {
        credentialStorage = await invoke<typeof credentialStorage>(
          "credential_storage_status",
        ).catch(() => credentialStorage);
        state.settings = await invoke<Settings>("get_settings");
        SERIES = state.settings.series;
      }
      render();
      if (action === "settings") await updateCredentialStatus();
      if (action === "shorts") await refreshShorts();
    } else if (action === "filter") {
      state.screen = "episodes";
      state.filter = id!;
      render();
    } else if (action === "select-media") {
      await pendingSaves;
      const e = await invoke<EpisodeView | null>("select_media", {
        id: state.active,
        kind: id,
      });
      if (e) {
        state.episodes[state.episodes.findIndex((x) => x.id === e.id)] = e;
        render();
        notify("File selected. Background uploads are queued.");
      }
    } else if (action === "check-remote-status") {
      await pendingSaves;
      try {
        const message = await invoke<string>("check_remote_status", {
          id: state.active,
          operation: id,
        });
        await refresh(true);
        notify(message);
      } catch (error) {
        notify(String(error));
      }
    } else if (action === "inspect-squarespace-schedule") {
      await pendingSaves;
      const message = await invoke<string>("inspect_squarespace_schedule", {
        id: state.active,
      });
      const result = document.querySelector("#squarespace-schedule-readback");
      if (result) result.textContent = message;
    } else if (action === "submit-torah") {
      const episodeId = state.active;
      await pendingSaves;
      if (!state.saved)
        throw new Error("Resolve the local save error before submitting.");
      const e = await invoke<EpisodeView>("submit_torah", { id: episodeId });
      state.episodes[state.episodes.findIndex((x) => x.id === e.id)] = e;
      if (state.active === episodeId && state.screen === "editor") render();
      notify(
        "Torah Anytime submission authorized. The final calls will use the reviewed metadata.",
      );
    } else if (action === "recheck-backblaze") {
      const episodeId = state.active;
      await pendingSaves;
      const updated = await invoke<EpisodeView>("recheck_backblaze_audio", {
        id: episodeId,
      });
      state.episodes[state.episodes.findIndex((x) => x.id === updated.id)] =
        updated;
      if (state.active === episodeId && state.screen === "editor") render();
      notify(
        updated.operations.audio?.message ||
          (updated.operations.audio?.status === "Failed"
            ? "Backblaze file was not listed. See the Backblaze audio row."
            : "Backblaze check finished."),
      );
    } else if (
      action === "resume-review-reconcile" ||
      action === "resume-review-retry"
    ) {
      const episodeId = state.active;
      await pendingSaves;
      if (!state.saved)
        throw new Error("Resolve the local save error before continuing.");
      const reupload = action === "resume-review-retry";
      if (id === "squarespace") {
        if (squarespaceBusy) return;
        button.setAttribute("disabled", "");
        await ensureSquarespaceConnection();
      }
      await invoke("resume_review", {
        id: episodeId,
        operation: id,
        reupload,
      });
      notify(
        id === "squarespace"
          ? reupload
            ? "Thumbnail retry queued on the saved duplicate."
            : "Squarespace draft work queued. The saved duplicate will be reused."
          : reupload
            ? "Upload queued. The worker will start when credentials are unlocked."
            : "Backblaze check queued. No manual IDs are required.",
      );
    } else if (action === "retry") {
      if (id === "squarespace") {
        if (squarespaceBusy) return;
        button.setAttribute("disabled", "");
        await ensureSquarespaceConnection();
      }
      await invoke("retry_operation", { id: state.active, operation: id });
      notify("Operation queued for retry.");
    } else if (action === "reset-description") {
      edit("descriptionOverride", null);
      await pendingSaves;
      render();
    } else if (action === "reset-slug") {
      edit("slugOverride", null);
      await pendingSaves;
      render();
    } else if (action === "cancel-squarespace") {
      await invoke("cancel_squarespace");
      squarespaceMessage = "Cancelling Squarespace sign-in…";
      updateSquarespaceControls();
    } else if (
      [
        "connect-squarespace",
        "reconnect-squarespace",
        "simultaneous-squarespace",
        "test-squarespace",
      ].includes(action!)
    ) {
      if (squarespaceBusy) return;
      squarespaceBusy = true;
      squarespaceBrowser = action !== "test-squarespace";
      squarespaceMessage =
        action === "test-squarespace"
          ? "Testing the saved Squarespace connection…"
          : "Opening Chrome for simultaneous browser/API verification…";
      updateSquarespaceControls();
      try {
        const message = await invoke<string>(
          action === "test-squarespace"
            ? "test_connection"
            : "connect_squarespace",
          action === "test-squarespace" ? { platform: "squarespace" } : {},
        );
        squarespaceMessage = message;
        state.settings = await invoke<Settings>("get_settings");
        SERIES = state.settings.series;
        notify(message);
      } catch (error) {
        squarespaceMessage = String(error);
        notify(squarespaceMessage);
      } finally {
        squarespaceBusy = false;
        squarespaceBrowser = false;
        updateSquarespaceControls();
      }
    } else if (action === "connect" || action === "test") {
      button.setAttribute("disabled", "");
      notify(
        action === "connect"
          ? "Complete authorization in your system browser."
          : "Testing connection…",
      );
      const message = await invoke<string>(
        action === "connect" ? "connect_google" : "test_connection",
        action === "connect" ? { account: id } : { platform: id },
      );
      notify(message);
      state.settings = await invoke<Settings>("get_settings");
      SERIES = state.settings.series;
      render();
      await updateCredentialStatus();
    } else if (action === "forget-credential") {
      await invoke("save_credential", { name: id, value: "" });
      await updateCredentialStatus();
      if (id?.startsWith("squarespace-")) {
        squarespaceMessage =
          "Squarespace connection removed from credential storage.";
        delete state.settings.accounts.squarespace;
        updateSquarespaceControls();
      }
      notify("Credential removed from storage.");
    } else if (action === "link") await invoke("open_link", { url: id });
    else if (action === "export-diagnostics") {
      await invoke("export_diagnostics");
      notify("Sync diagnostics export finished.");
    } else if (action === "export") {
      await pendingSaves;
      await invoke("export_workspace");
      notify("Workspace export finished.");
    } else if (action === "investigation")
      notify(
        "See docs/technical-investigation.md in the project for implementation status and verification requirements.",
      );
  } catch (error) {
    notify(String(error));
  } finally {
    button.removeAttribute("disabled");
  }
});
root.addEventListener("submit", async (event) => {
  const form = event.target as HTMLFormElement;
  if (!["vault-form", "vault-unlock-prompt-form"].includes(form.id)) return;
  event.preventDefault();
  if (vaultBusy) return;
  const passwordInput = form.elements.namedItem(
    "vaultPassword",
  ) as HTMLInputElement;
  const confirmation = form.elements.namedItem(
    "vaultConfirm",
  ) as HTMLInputElement | null;
  if (confirmation && passwordInput.value !== confirmation.value) {
    notify("Vault passwords do not match.");
    return;
  }
  const password = passwordInput.value;
  passwordInput.value = "";
  if (confirmation) confirmation.value = "";
  vaultBusy = true;
  vaultError = "";
  const errorElement = form.querySelector<HTMLElement>(".vault-error");
  if (errorElement) errorElement.textContent = "";
  const submit = form.querySelector<HTMLButtonElement>(
    'button[type="submit"]',
  )!;
  submit.disabled = true;
  try {
    await invoke(
      credentialStorage.encryptedFile
        ? "unlock_credential_vault"
        : "create_credential_vault",
      { password },
    );
    credentialStorage = await invoke("credential_storage_status");
    vaultPromptOpen = false;
    vaultError = "";
    render();
    await updateCredentialStatus();
    notify("Encrypted credentials unlocked for this session.");
  } catch (error) {
    vaultError = String(error);
    if (errorElement) errorElement.textContent = vaultError;
    passwordInput.focus();
    notify(vaultError);
  } finally {
    vaultBusy = false;
    submit.disabled = false;
  }
});
root.addEventListener("submit", async (event) => {
  const form = (event.target as HTMLElement).closest<HTMLFormElement>(
    ".credential-form",
  );
  if (!form) return;
  event.preventDefault();
  const input = form.elements.namedItem("credential") as HTMLInputElement;
  try {
    await invoke("save_credential", {
      name: form.dataset.credential,
      value: input.value,
    });
    input.value = "";
    await updateCredentialStatus();
    notify("Credential saved to your selected storage.");
  } catch (error) {
    notify(String(error));
  }
});
let pendingSettingsSaves: Promise<void> = Promise.resolve();
let settingsSaveError = "";
function queueSettingsSave() {
  const settings = structuredClone(state.settings);
  pendingSettingsSaves = pendingSettingsSaves.then(async () => {
    try {
      await invoke<void>("save_settings", { settings });
      settingsSaveError = "";
    } catch (error) {
      settingsSaveError = String(error);
      notify(settingsSaveError);
    }
  });
}
root.addEventListener("change", (event) => {
  const input = event.target as HTMLInputElement;
  try {
    if (input.matches("[data-torah-topic]")) {
      const category = input.value ? Number(input.value) : null;
      const episode = selected();
      if (!episode) return;
      document.querySelector("#torah-topic-fields")!.innerHTML =
        torahEpisodeTopics({
          ...episode,
          torahCategory: category,
          torahSubcategory: null,
        });
      saveEpisodePatch(
        { torahCategory: category, torahSubcategory: null },
        "torahCategory",
      );
    } else if (input.matches("[data-torah-subtopic]")) {
      saveEpisodePatch(
        { torahSubcategory: input.value ? Number(input.value) : null },
        "torahSubcategory",
      );
    } else if (input.dataset.config === "torahConfig") {
      const series = input.dataset.series!;
      const wrapper = document.querySelector(`#torah-defaults-${series}`);
      if (wrapper) wrapper.outerHTML = torahDefaults(series);
    } else if (
      input.matches(
        "[data-torah-default-topic], [data-torah-default-subtopic], [data-torah-default-field]",
      )
    ) {
      const series = input.dataset.series!;
      const config = readTorahConfig(series);
      if (input.matches("[data-torah-default-topic]")) {
        config.category = Number(input.value);
        config.subcategory = null;
      } else if (input.matches("[data-torah-default-subtopic]"))
        config.subcategory = input.value ? Number(input.value) : null;
      else
        config[input.dataset.torahDefaultField!] = input.value
          ? Number(input.value)
          : null;
      state.settings.series[series].torahConfig = JSON.stringify(config);
      queueSettingsSave();
      document.querySelector(`#torah-defaults-${series}`)!.outerHTML =
        torahDefaults(series);
      const advanced = document.querySelector<HTMLTextAreaElement>(
        `[data-config="torahConfig"][data-series="${series}"]`,
      );
      if (advanced) advanced.value = state.settings.series[series].torahConfig;
    }
  } catch (error) {
    notify(String(error));
  }
});
root.addEventListener("input", (event) => {
  const input = event.target as HTMLInputElement;
  if (input.dataset.field) edit(input.dataset.field, input.value);
  else if (input.id === "episode-search") {
    state.query = input.value;
    updateEpisodeResults();
  } else if (input.dataset.setting || input.dataset.config) {
    if (input.dataset.setting)
      (state.settings as unknown as Record<string, unknown>)[
        input.dataset.setting
      ] = input.value;
    else
      (
        state.settings.series[input.dataset.series!] as unknown as Record<
          string,
          unknown
        >
      )[input.dataset.config!] = input.value;
    queueSettingsSave();
  }
});
document.addEventListener("keydown", (event) => {
  if (vaultPromptOpen) {
    if (event.key === "Escape" && !vaultBusy) {
      event.preventDefault();
      vaultPromptOpen = false;
      render();
      return;
    }
    if (event.key === "Tab") {
      const fields = [
        ...document.querySelectorAll<HTMLElement>(
          ".vault-dialog input, .vault-dialog button:not([disabled])",
        ),
      ];
      const first = fields[0],
        last = fields.at(-1);
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last?.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first?.focus();
      }
    }
    return;
  }
  if (!state.modal) return;
  if (event.key === "Escape") {
    state.modal = false;
    render();
  }
  if (event.key === "Tab") {
    const buttons = [
      ...document.querySelectorAll<HTMLButtonElement>(".modal button"),
    ];
    const first = buttons[0],
      last = buttons.at(-1)!;
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  }
});
async function updateCredentialStatus() {
  const slots =
    credentialStorage.encryptedFile && !credentialStorage.locked
      ? await invoke<string[]>("credential_status")
      : [];
  for (const element of document.querySelectorAll<HTMLElement>("[data-slot]"))
    element.textContent = credentialStorage.locked
      ? "Unlock the encrypted vault to check"
      : !credentialStorage.encryptedFile
        ? "Create the encrypted credential file first"
        : slots.includes(element.dataset.slot!)
          ? "Saved in encrypted vault"
          : "Not configured";
}
async function handleMediaDrop(payload: {
  type?: string;
  paths?: string[];
  position?: { x: number; y: number };
}) {
  document
    .querySelectorAll(".upload.drag-over")
    .forEach((el) => el.classList.remove("drag-over"));
  if (
    payload.type === "leave" ||
    state.screen !== "editor" ||
    !state.active ||
    !payload.position
  )
    return;
  const { x, y } = payload.position;
  // Wry's macOS drag handler reports AppKit points, already in CSS pixels.
  // Other desktop backends report physical pixels.
  const scale = navigator.platform.startsWith("Mac")
    ? 1
    : window.devicePixelRatio;
  const target = document
    .elementFromPoint(x / scale, y / scale)
    ?.closest<HTMLElement>("[data-drop-kind]");
  if (!target) return;
  if (payload.type !== "drop") {
    target.classList.add("drag-over");
    return;
  }
  const episodeId = state.active;
  const kind = target.dataset.dropKind;
  try {
    if (payload.paths?.length !== 1)
      throw new Error("Drop one file onto the matching media row.");
    await pendingSaves;
    const episode = await invoke<EpisodeView | null>("select_media", {
      id: episodeId,
      kind,
      path: payload.paths[0],
    });
    if (episode) {
      state.episodes[state.episodes.findIndex((e) => e.id === episode.id)] =
        episode;
      render();
      notify("File selected. Background uploads are queued.");
    }
  } catch (error) {
    notify(String(error));
  }
}
async function boot() {
  credentialStorage = await invoke<typeof credentialStorage>(
    "credential_storage_status",
  ).catch(() => credentialStorage);
  if (!isTauri()) {
    root.innerHTML =
      '<div class="skeleton"><h1>Orlofsky Publishing Studio</h1><p>This interface runs inside the desktop app. Launch it with npm run tauri dev.</p></div>';
    return;
  }
  [state.episodes, state.settings] = await Promise.all([
    invoke<EpisodeView[]>("list_episodes"),
    invoke<Settings>("get_settings"),
  ]);
  await listen("shorts-changed", () => {
    void refreshShorts().catch((error) => notify(String(error)));
  });
  await refreshShorts();
  SERIES = state.settings.series;
  vaultPromptOpen = credentialStorage.locked;
  for (const type of ["enter", "over", "drop", "leave"] as const) {
    await listen<{ paths?: string[]; position?: { x: number; y: number } }>(
      `tauri://drag-${type}`,
      ({ payload }) => {
        void handleMediaDrop({ ...payload, type });
      },
    );
  }
  await listen<string>("squarespace-auth-progress", ({ payload }) => {
    squarespaceMessage = payload;
    updateSquarespaceControls();
  });
  await listen<string>("episode-changed", () => {
    void refresh(true).catch((error) => notify(String(error)));
  });
  await listen<{ episodeId: string; operation: string; progress: number }>(
    "upload-progress",
    ({ payload }) => {
      const e = state.episodes.find((e) => e.id === payload.episodeId);
      if (e) {
        const op = e.operations[payload.operation];
        if (op) op.progress = payload.progress;
        if (state.active === e.id && state.screen === "editor")
          document.querySelector("#operations")!.innerHTML = operations(e);
      }
    },
  );
  render();
}
void boot().catch((error) => {
  root.innerHTML =
    '<div class="skeleton"><h1>Unable to open the local workspace</h1></div>';
  notify(String(error));
});
