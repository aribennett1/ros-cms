> Current credential storage: the desktop app uses only the password-unlocked encrypted file. The completed one-time migration utility has been removed. Current Squarespace field/preservation requirements are in [squarespace-workflow.md](squarespace-workflow.md).

# Integration status after the desktop pivot

The current architecture is Tauri 2 + Rust + TypeScript, SQLite, and the encrypted credential vault. The former independent-origin browser CORS blockers do not apply to Rust HTTP requests. No hosted helper, browser automation runtime, extension, or cloud database is introduced.

## Verified research

- Backblaze documents native account authorization, upload URL acquisition, server-side copying, and safe version deletion. Native Rust requests can call these endpoints. The current adapter streams local audio and uses ownership metadata, collision checks, and server-side copy. It retains previous objects; automatic deletion is disabled until downstream references can be verified. Files over the single-operation limit currently report an explicit unsupported error; multipart upload/copy remains required. API code is not a substitute for a live controlled-object test.
- The referenced Squarespace implementation uses session-cookie authentication with a CSRF crumb. The user’s admin site is `https://rabbiorlofsky.squarespace.com/config/pages`, and public site is `https://www.rabbiorlofsky.com/`. Prior read-only preflight confirmed the browser limitation; Rust removes that barrier. Existing 7.0 draft structure, audio enclosure keys, sponsor block mappings, and scheduling payloads still require authenticated investigation. Do not assume newer Fluid Engine/page-section APIs apply to the existing 7.0 templates.
- Google supports desktop OAuth through the system browser with PKCE and loopback redirects. The backend implements that flow, refresh token handling, private/resumable video uploads, Drive staging uploads, thumbnail requests, and YouTube metadata/schedule readback. Controlled private-resource tests and account authorization are still needed.
- The private `docs/tatScript.gs` provides existing Torah Anytime login, remote ingestion, upload-completion checking, lecture creation, thumbnail payload, and processing knowledge. No private credential has been used or copied into public code. It remains gitignored and excluded from formatting and bundles.

## Torah Anytime saved page

Inspected `/Users/ericbennett/Downloads/Upload Media.html` and its saved asset folder, without copying account data into this repository. The saved form confirms:

| Meaning            | Selector                         | Input format                         |
| ------------------ | -------------------------------- | ------------------------------------ |
| Recorded date/time | `input[name="date_recorded"]`    | `datetime-local`, `YYYY-MM-DDTHH:mm` |
| Enable scheduling  | `input[name="schedule publish"]` | Checkbox, visually hidden            |
| Date to post       | `input[name="schedule_publish"]` | `datetime-local`, `YYYY-MM-DDTHH:mm` |
| Description        | `textarea[name="desc"]`          | Multiline plain text                 |

The saved JavaScript assets contain no matching scheduling or lecture-payload implementation. The form proves the names and local input format, but not the final authenticated request, API timezone interpretation, or actual native scheduling behavior. Per the user’s current workflow, recording date/time follows publication date/time; the separate recorded-date UI fields were removed. The preview consumes the canonical description and publication instant.

No Playwright runtime has been added. Use direct backend HTTP where possible; authenticated request capture may establish the remaining payload details. Automatic Drive-video ingestion and explicitly authorized final submission are now implemented, with persisted IDs and snapshots. Native scheduling is gated on matching remote timestamp readback before `/publish`; live verification of those semantics remains pending. Never automatically resubmit after editing metadata.

## Safety and verification boundaries

Routine tests use local data only. No production episode, lecture, B2 object, or video has been modified. Uncertain resource creation is persisted for review rather than blindly repeated. Successful metadata snapshots and remote IDs must be retained across retries. Backend completion reloads the latest SQLite episode to preserve edits made during uploads.

Remaining work is documented in README.md. Any live verification must use unpublished Squarespace drafts, private YouTube videos, uniquely named B2 objects, and controlled staging files. No real publishing credentials are required for local formatting, linting, unit tests, or packaging.

References: [Tauri architecture](https://v2.tauri.app/concept/), [Google desktop OAuth](https://developers.google.com/identity/protocols/oauth2/native-app), [B2 copy](https://www.backblaze.com/apidocs/b2-copy-file), [Squarespace research repository](https://github.com/timncox/squarespace-mcp).

## Torah Anytime authentication and staged publishing contract

The existing private script establishes the following sequence. Preserve these stages separately when implementing submission; the login token is shared across them.

1. `POST /login` on `https://api.torahanytime.com` accepts JSON containing `email`, `password`, and `base_url: "https://torahanytime.com"`. The response's `token` becomes the bearer credential.
2. `POST /uploads/url-fetch` starts ingestion with `name`, `url`, `uploader_version`, and `user_agent` from the existing workflow. Its success only means ingestion was requested.
3. `GET /uploads` finds the upload; `GET /uploads/{upload.id}` checks `upload_completed`. Do not create/process a lecture before completion.
4. `POST /admin/lectures` creates the lecture metadata (including any thumbnail payload prepared by the existing workflow) and returns `id`. Creation and media processing are different operations.
5. `POST /uploads/{upload.id}/publish` connects that upload with the returned `lectureId` and the `shouldApplyWatermark`, `shouldBeHd`, and `shouldSkipIntro` flags. Native publication scheduling must still be verified separately; the route's name alone does not establish schedule semantics.

Persist the upload ID, lecture ID, and each stage's outcome before proceeding. After an uncertain write response, reconcile the remote state rather than replaying the write. A renewed login must not restart ingestion or create another lecture. Staged files remain available throughout ingestion and final submission. After the final `/publish` response succeeds and its result is saved, a separate job permanently deletes only the submitted Drive video by its snapshot ID, as explicitly requested. It never deletes files by name or empties Trash.

Authentication is now implemented in the Rust adapter. Username/email, password, and the cached bearer token remain in the encrypted credential vault. A shared lock prevents duplicate concurrent logins and invalidates the old token when credentials change. JWT expiry is an optional renewal hint, not local signature verification; opaque tokens are supported. On a read-only 401 response the adapter renews once, while 403 is reported as an account permission problem. Response bodies and tokens are excluded from error messages and frontend responses. HTTP redirects are disabled, so credentials are not forwarded to another location.

The connection test only calls `/login` and `GET /uploads`; it cannot submit a lecture. The supplied script has no usable password, so a live authenticated request remains pending user-entered credentials. Mocked HTTP tests cover the exact login JSON, credential-store abstraction, cache reuse, concurrent login deduplication, credential replacement, malformed responses, token renewal bounds, and error redaction.

## Implemented ingestion and submission gate

The planner automatically queues Drive video sharing for Torah Anytime, then ingestion as soon as the Drive upload and sharing are verified. It never queues `torahSubmit`. Ingestion uses a stable episode/Drive-ID filename, reconciles by that name, requests `/uploads/url-fetch` only when needed, and polls `/uploads/{id}` every 15 seconds while import is incomplete. Waiting does not consume the network retry budget. Only the video is made shareable for ingestion; the local thumbnail is encoded as the existing script's base64 + MD5 `FILE_photo` object at lecture creation.

`submit_torah` is an explicit Tauri command called only by the editor's Submit button. In one SQLite transaction it freezes the current metadata and authorizes/enqueues the final job. Duplicate authorizations are rejected. The final job checks the authorized upload, creates a lecture, persists its ID, then sends `/uploads/{uploadId}/publish`. Metadata changes afterward are shown as differences and never trigger another final submission. A rejected second call can be retried with the stored lecture ID; unknown write outcomes pause for review.

The dashboard HAR confirms scheduling uses `publish_by_date` as canonical UTC, and `date_recorded` is a local calendar date. The app reads `publish_by_date` through `GET /admin/lectures/{id}` before the final call. The form input name `schedule_publish` is not the API field. If the request fails or the timestamp is absent/different, `/publish` is not called and the saved lecture ID is displayed for review. No schedule means explicit immediate-processing intent in the preview. A successful final HTTP response is recorded as Submitted, not as proof of scheduled/public publication.

Mocked-HTTP tests cover automatic ingestion before authorization, the two final calls only after authorization, frozen metadata during concurrent edits, duplicate-click prevention, saved-ID retry, uncertain creation, unverified schedule rejection, ingestion waiting without repeated POSTs, and restart recovery around each irreversible stage. No real lecture, upload, or public sharing permission was created by these tests.

## Permanent Drive video cleanup after submission

Following a durably recorded successful `/uploads/{uploadId}/publish` response, the planner queues `driveVideoCleanup` independently from `torahSubmit`. Eligibility requires a Submitted snapshot, lecture ID, submission timestamp, and the matching app-owned video record. Failed or uncertain submissions never authorize deletion.

The cleanup adapter checks the submitted video's exact Drive ID, `appProperties.episodeId`, `appProperties.kind=video`, and video MIME type. It uses [Drive files.delete](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/delete): `DELETE /drive/v3/files/{fileId}?supportsAllDrives=true`. This permanently deletes that file directly, without moving it to Trash or retaining it for 30 days. It does not call emptyTrash. Local video files, Drive thumbnails, YouTube videos, unrelated Drive files, and any newer replacement video are left alone.

The target ID comes from the frozen submission, including when that resource has moved into the episode's previous-video history. An ownership/type mismatch stops cleanup before DELETE. After deletion, a file lookup must return 404 before deletion is recorded locally. The job persists its target and request marker: if a DELETE response is lost and a retry finds that same requested file absent, cleanup completes without another write. A missing file before any deletion request requires account/access review rather than claiming a confirmed deletion.

Deletion is a separate persistent, bounded-retry operation. A cleanup failure cannot change the Submitted state or replay either final Torah Anytime call. A deletion timestamp preserves remote-ID history, hides the dead video link, and prevents automatic upload, sharing, or ingestion of the same deleted staging copy. Mocked HTTP tests cover the permanent DELETE and empty body, success gating, exact snapshot target despite replacements, ownership/type rejection, lost-response retry, no repeat deletion, preservation of the thumbnail/submission, and preventing re-upload after cleanup. No real Drive file was deleted during these tests.

## Squarespace browser authentication and simultaneous-use verification

Web research found an existing implementation in [timncox/squarespace-mcp](https://github.com/timncox/squarespace-mcp). Its interactive Chrome capture includes HttpOnly `member-session` cookies, site-specific crumbs, read-only health checks, and crumb refresh. Its [operational notes](https://github.com/timncox/squarespace-mcp/blob/main/CLAUDE.md) report short-lived per-site sessions and cookie rotation during browser use. The second project reviewed, [squarespace-pp-cli](https://github.com/zaydiscold/squarespace-pp-cli), documents manually provided browser cookies for account reads, not a direct replacement for automatic Google-backed editor login. The [documented Squarespace OAuth/API scopes](https://commerce-apis.squarespace.com/commerce-apis/authentication-and-permissions) cover commerce access, not the blog-editor session needed here.

The new adapter uses installed Chrome with a dedicated, OS-user-only profile. Rust talks directly to a loopback CDP endpoint: no MCP, Node, bundled Chromium, browser extension, or privileged external Tauri webview is introduced. [Chrome requires a non-default profile for remote debugging](https://developer.chrome.com/blog/remote-debugging-port). URL-scoped cookie requests and an additional exact-site/domain/path filter exclude Google and unrelated Squarespace-site cookies. HttpOnly cookies are obtained through CDP, never document.cookie.

Connect/Reconnect and Test simultaneous use perform concurrent read-only `GetCollections` requests in Chrome and Rust. Neither cookie presence nor a login page marks the connection complete. Both overlapping requests must pass, then the app captures the latest browser cookie state, closes the dedicated browser, and verifies the backend session again before persisting it. The saved encrypted-vault bundle records that the overlap check passed; a legacy/manual cookie import cannot bypass this check. The regular Test connection button reads the authenticated endpoint, refreshes CSRF crumbs once on a crumb error, and stores updated member-session cookies from Set-Cookie. Secrets, CDP payloads, and provider error bodies are never shown in logs/frontend responses.

Automated tests cover cookie scope/HttpOnly handling, header injection rejection, expiry, actual API-vs-login response validation, cookie rotation, Set-Cookie and config-HTML crumb repair, failure redaction, and a barrier proving that the native HTTP and CDP/browser checks actually overlap. Optional installed-Chrome smoke tests exercise real HttpOnly cookie capture and simultaneous local browser/Rust HTTP reads in temporary headless profiles.

**Verification boundary:** local fixture tests cannot establish that this user's Google login succeeds or that the normal Chrome profile remains usable with the backend. The setup guide therefore requires keeping the normal editor open, running Connect/Test simultaneous use, reloading the normal editor, and retesting the saved backend session. Until those live checks pass, account authentication/simultaneous use is explicitly unverified. This change implements the connection mechanism and real test controls; it does not implement or certify Squarespace 7.0 post mutations or native scheduling.

Google rejected the initial debug-enabled sign-in window with “This browser or app may not be secure.” Connect now first launches the dedicated profile without debugging, waits for the user to finish sign-in and quit that Chrome instance, then reopens the profile with CDP for scoped capture and the existing overlapping read checks. Google login acceptance and normal-browser coexistence remain live verification requirements; no automation-detection overrides or account-security changes are used.

The main-show HAR now establishes `/api/content/copy/item` with `copyWorkflowState=4`, duplicate-only `/main-image` replacement, and full post PUT with draft state 4. The implemented explicit draft job preserves IDs/checkpoints, maps the observed component layout, keeps the footer, refetches new thumbnail metadata, and requires matching draft readback. The HAR omitted response bodies, so strict response handling remains to be verified live. Neither this capture nor the implementation establishes native scheduling. See [squarespace-workflow.md](squarespace-workflow.md) for the complete mapping and limitations.

## Sync diagnostics

Settings → **Export sync diagnostics** saves the latest 2,000 diagnostic events from
SQLite. Events include UTC timestamps, episode/job IDs, operation, attempt outcomes,
Squarespace thumbnail host/change/ID checks, and Torah Anytime upload IDs and
`upload_completed` values. Credential values, cookies, authorization headers, upload
session URLs, and full provider response bodies are excluded. Capture an export
after reproducing a stalled operation; collection starts with this app version and
cannot reconstruct earlier provider responses.

New Torah Anytime imports use the readable episode title with an `.mp4` extension,
matching the working script’s upload-name contract. Saved checkpoints and legacy `ros-<episode>-<drive>.mp4` uploads are retained,
and subsequent polls use the saved upload ID. A filename alone does not establish
whether Drive ingestion succeeded; completion accepts the provider's boolean
`upload_completed: true` or numeric `upload_completed: 1` in both ingestion and final
submission checks. Torah Anytime lecture titles use the episode title without an
episode-number suffix; YouTube and Squarespace retain `(Ep. {number})`. Squarespace accepts HTTPS thumbnail URLs on both
`squarespace-cdn.com` and `static1.squarespace.com`, while still requiring a changed
cover after the saved thumbnail-upload checkpoint before saving content. Live 7.0
post responses omit `mainImageId`; it is optional.

## Sync diagnostics version 2

Exports now include a point-in-time projection of episode operations, owned remote IDs,
TorahAnytime submission stages and reviewed IDs, and queued job states/checkpoints.
They omit credentials, resumable session URLs, raw provider bodies, descriptions,
local file paths, and thumbnail data. Historical version 1 exports cannot recover
API response fields that were never recorded.

Each TorahAnytime workflow GET/POST has a request ID, method, endpoint path,
start event, elapsed time, and completion/error event. Successful responses include
HTTP status. Error messages retain provider HTTP status when available. The adapter
may refresh an expired token internally; the trace represents the workflow API call,
not each token-refresh HTTP exchange. Request summaries allowlist series, category,
schedule and lecture ID; response summaries allowlist field names, IDs and status
values. Lecture creation, ingestion and video processing have separate events.

**Check remote status** reads saved YouTube/Squarespace details before correcting
local status. The TorahAnytime check reads the saved lecture and matching media
bucket entries, records returned series/schedule fields and matching upload IDs,
and makes no submission calls. A remaining bucket file alone does not establish
that the app uploaded twice or that a scheduled lecture failed. The check does not
infer published/processed status from a lecture's existence.

Schedule comparisons use the same second. Squarespace layout checks normalize
numeric JSON representations while retaining every field and array position;
real differences report their exact field path. TorahAnytime series readback
supports numeric/string IDs, ID objects, and lecture response envelopes. An explicit different series ID or a missing/different requested schedule prevents
a final processing call. Missing series fields alone do not: the live lecture
endpoint omits those fields.

## Dashboard HAR corrections (December 18, 2026)

The supplied dashboard HAR updates existing lecture 500155 with `POST /admin/lectures`
including its `id`, `series: 937`, `publish_by_date: 2026-12-22T14:00:00.000Z`, and
`date_recorded: 2026-12-22`, then receives HTTP 200 from the upload's `/publish`.
The replacement file is unrelated to the app's ingestion identity.

New submissions use that schedule/date contract. Existing lectures are left for
manual correction in the dashboard; no schedule repair or replacement-media flow
was added. Final submission remains gated by the user's Submit action. Read-only
checks report **Lecture saved**, not **Submitted**, unless the app has recorded an
accepted processing request. No live submissions were made while implementing
these corrections.

Squarespace nested `body.layout.collectionId` and `contentItemId` references are
preserved and excluded from readback equality. Top-level post and collection IDs,
the entire remaining layout/content, thumbnail checkpoint, scheduled state, and
publication time remain verified.
