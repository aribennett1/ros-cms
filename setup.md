# Authentication setup

## Local removal and encrypted credentials

In the episode editor choose **Remove from this Mac…**, then **Remove local episode**. This first permanently deletes the episode’s staged Drive video and thumbnail, including recorded previous versions and files already in Trash, then removes the local episode and its queued/failed jobs. It deletes only those Drive file IDs; it does not empty unrelated Trash. Source media, B2 objects, YouTube videos, Torah Anytime lectures, and Squarespace posts are retained. If Drive cleanup fails, the local record is retained and background jobs remain paused across restarts; retry **Remove local episode** to finish. Export a workspace backup first if you want to retain the record. Removal is refused while any job for that episode is running; wait for completion and try again. Removing a record does not revoke a submission that already happened or undo cleanup already performed. New episode numbering is still suggested from remaining local records; review it after removing numbered episodes.

The desktop app now uses only an encrypted credential file. Settings → **Credential storage** lets you create it with a password of at least 12 characters and a matching confirmation. The app uses only this file. Existing migrated credentials remain available after unlocking; newly configured services use the same encrypted store.

The encrypted file is `~/Library/Application Support/com.rabbiorlofsky.publisher/credentials.vault.json`. It uses Argon2id (64 MiB, three passes, one lane) for password-to-key derivation and AES-256-GCM authenticated encryption with a fresh random nonce on every save. Only ciphertext is written, using a restricted-permission atomic temporary file and rename. The password is not saved. The derived key stays in native process memory for the session and is cleared on lock/drop; temporary plaintext buffers and stored values are cleared when released. Like other desktop password managers, this does not protect an unlocked process from a compromised OS or guarantee that all IPC/runtime copies can be erased.

Credentials and refreshed tokens use only the encrypted file, with no OS credential-store fallback when locked. Reopen the app and unlock once in Settings; background work pauses until unlocked. **Lock credentials** is available after active queued work finishes. On exit the in-memory key is discarded. Password loss cannot be recovered: keep a secure backup of the encrypted file and remember its password. Workspace exports exclude both this file and credentials. Chrome's dedicated Squarespace profile maintains its own browser-session data separately; locking the vault does not log out Chrome.

Squarespace editorial rules and all three collection IDs are recorded in [docs/squarespace-workflow.md](docs/squarespace-workflow.md). The main-show editor offers **Schedule main episode on Squarespace**, with explicit queued duplication, image replacement, and scheduled state/time readback. The HAR-based implementation still needs live verification. Other-series writes remain unfinished.

## Service configuration

This guide describes the authentication that the current desktop app is designed to use. It does **not** mean every publishing adapter is complete or live-tested. See [README.md](README.md#current-implementation-status) for implementation status.

Open **Orlofsky Publishing Studio → Settings**. Secrets entered with **Save credential** are stored in the unlocked encrypted file. The app displays whether a credential exists without returning its value to the frontend. Client IDs, folder IDs, templates, and series settings are ordinary SQLite configuration.

Keep real credentials out of this file, Git, screenshots, and issue reports. `docs/tatScript.gs` is private and must remain gitignored.

## 1. YouTube and Google Drive

### Create the Google application once

1. Open [Google Cloud Console](https://console.cloud.google.com/) and select or create a project for this personal app.
2. In **APIs & Services → Library**, enable **YouTube Data API v3** and **Google Drive API**.
3. In **Google Auth Platform**, configure the consent screen with an app name and your contact details. For a personal Google account, use an External audience and add the account you will sign in with as a test user while the app is in Testing.
4. Create an OAuth client with application type **Desktop app**. Do not choose Web application or a service account. Copy its client ID and client secret; if downloading its JSON file, keep that file outside this repository.
5. In the app's Settings, paste the client ID into **Desktop OAuth client ID**. This field saves automatically. Paste the client secret into **Google desktop client secret** and click **Save credential**.

A desktop client uses a temporary `http://localhost:<port>/oauth` callback. You do not configure a public callback server or a static website origin. See [Google's desktop OAuth guide](https://developers.google.com/identity/protocols/oauth2/native-app).

### Connect the accounts

1. Under **YouTube**, click **Connect in system browser**, select the Google account that owns or can manage the intended channel, and grant access. Return to the app when prompted.
2. Click **Test connection** and check that the returned channel name is correct.
3. Under **Google Drive**, click **Connect in system browser** and grant access. You can select the same Google account or another account.
4. Click its **Test connection** and check the account name.

The two connections are currently separate consent flows. YouTube requests `youtube.force-ssl`; Drive requests `drive.file`. Access and refresh tokens are saved in the encrypted vault, and the backend refreshes access tokens when needed. Browser login does not require pasting tokens manually.

For staging, enter a folder ID in **Drive staging folder ID**, or leave it blank to use My Drive. A folder URL ends in `/folders/FOLDER_ID`. The `drive.file` scope does not grant arbitrary access to every existing folder: folder selection/access still needs live verification in this app. If a folder is rejected, leave the ID blank for initial controlled testing. Per-series folder overrides are available below the account settings.

### Troubleshooting

- **Access blocked / test user required:** check the consent screen, audience, test users, and selected Google project.
- **Invalid client / client secret:** verify both values belong to the same Desktop OAuth client.
- **Callback timed out:** complete browser consent within three minutes, then reconnect if necessary.
- **Wrong channel:** reconnect YouTube with the intended account/channel identity.
- **API disabled / permission or quota error:** verify API enablement and project/account permissions. YouTube upload and scheduling restrictions can require additional project review.
- **Refresh token stops working:** reconnect. External apps in Testing can receive refresh tokens with a seven-day lifetime for these scopes; authorization is not guaranteed to last indefinitely. See [Google's token expiration guidance](https://developers.google.com/identity/protocols/oauth2#expiration).

## 2. Backblaze B2

Backblaze's native API uses an application key rather than Google OAuth. The current app requires a key ID and application key entered once; it does not capture credentials from a browser login.

1. Sign in to the [Backblaze console](https://secure.backblaze.com/).
2. Go to **B2 Cloud Storage → Application Keys → Add a New Application Key**.
3. Give the key a recognizable name, such as `orlofsky-publisher`. Create a normal application key; do not paste your master key into the app.
4. Grant the access needed to list buckets and files, read files, write/copy files, and delete the original file version after a rename. In the console, the Read and Write option supplies the main file access; ensure bucket-name listing is permitted where offered. Current operations use `listBuckets`, `listFiles`, `readFiles`, `writeFiles`, and `deleteFiles`. Rename cleanup requires `deleteFiles`.
5. Copy the **keyID** and **applicationKey** immediately; the secret is only shown at creation.
6. In Settings → **Backblaze B2**, save **Application key ID** and **Application key** separately with **Save credential**.
7. Click **Test authorization**. The current test checks authorization and access to the main show's configured bucket, not every series.

**Current key compatibility limitation:** the adapter uses `b2_authorize_account` v2 and one shared credential pair. Backblaze's newer keys restricted to a selected group of buckets require v4 authorization and are not supported yet. For all three series, the current implementation needs a standard key able to access all three buckets; if creating a new unrestricted key, choose the standard all-buckets option rather than a selected multi-bucket restriction. If granting all-bucket access is unsuitable, wait for scoped multi-bucket/per-series key support. A single-bucket key can only serve that bucket, and the main-bucket connection test will fail for a key scoped elsewhere. See [Backblaze's API version notes](https://www.backblaze.com/apidocs/b2-authorize-account).

The series defaults already include:

| Series         | Bucket                  | Directory   |
| -------------- | ----------------------- | ----------- |
| Main show      | `rabbi-orlofsky-show`   | `episodes/` |
| Parsha in Five | `orlofsky-parasha-in-5` | Root        |
| Q&A            | `Q-A-Podcast`           | Root        |

Do not recreate these buckets or change existing production permissions just to configure the app. No Blubrry login is needed: it contributes the tracking URL prefix only.

Reference: [Create and manage Backblaze application keys](https://www.backblaze.com/docs/cloud-storage-create-and-manage-app-keys).

### Required YouTube channel and thumbnail recovery

The required destination defaults to **@RabbiOrlofsky**. Settings accepts an `@handle` or channel ID. Before uploads, resumed upload requests, metadata changes, and thumbnail changes, the backend resolves the configured handle through YouTube and checks the authorized channel. Settings → YouTube → **Test connection** reports the channel name and ID and rejects a mismatch. Reconnect and select the intended YouTube channel/Brand Account in Google's chooser; choosing the same Gmail address alone does not prove the correct channel was authorized.

Existing videos stay on the channel where they were uploaded. The app does not delete or move them when reconnecting. Thumbnail/metadata updates check that the saved video belongs to the required channel. A thumbnail HTTP 404 means the video could not be found for that request; verify the saved link and channel before retrying. An old resumable session without a recorded channel, or one from another channel, requires remote review instead of automatic resumption. Selecting a different video uploads a new private YouTube video, applies the episode schedule after the thumbnail is ready, and updates the website embed. The original is deleted only if a fresh YouTube lookup confirms it is private with a future publishAt schedule, and after the replacement and any website update are verified. Public, unlisted, and unscheduled videos are retained; the app reports that the old video is no longer scheduled. A missing old video does not block the new upload; the app reports that it was not deleted because it was not found. Cleanup has its own retry operation and resumes after restart. Replacement changes the YouTube URL; deletion is permanent. Deletion requires access on the configured channel.

## 3. Squarespace 7.0 — browser connection and read-only verification

Keep using **Continue with Google** for your Squarespace account. This is separate from the YouTube/Drive OAuth connection: those Google API tokens cannot authenticate the Squarespace editor. No Squarespace password or Gmail password is entered into this app.

1. Install **Google Chrome** in `/Applications` or your user's `Applications` folder. The app uses installed Chrome; it does not bundle Chromium or a Node runtime.
2. In Settings → **Squarespace 7.0**, click **Connect Squarespace**. The app opens a separate Chrome profile at `~/Library/Application Support/com.rabbiorlofsky.publisher/squarespace-chrome/`. It does not read or automate your personal Chrome profile.
3. In that window, finish Squarespace sign-in using **Continue with Google**, including any Google verification/2FA. Choose the account that can edit `rabbiorlofsky.squarespace.com`. This first window runs without remote debugging or app control. After the Squarespace editor loads, quit that dedicated Chrome instance with **Command-Q**. The app then reopens the same profile for verification. Finish this first step within ten minutes, or cancel and reconnect.
4. In the reopened verification window, the app captures applicable Squarespace cookies (including HttpOnly cookies) and the CSRF crumb. **Cookie presence is not sufficient:** it concurrently requests the site's private collections endpoint from Chrome and from Rust. Both requests must succeed. It then captures the latest site cookies, closes the dedicated Chrome window to stop further browser-side rotation, and runs a final Rust connection check.
5. Only after all those checks pass is the session saved in the encrypted vault and the connection marked verified. Watch the status beside the controls; a login page, HTTP 401/403, incomplete session, or failed simultaneous-use check does not count as a connection.
6. Click **Test connection** to check the saved session with a real read-only API request. It refreshes a stale CSRF crumb once when possible and persists rotated Squarespace cookies. It never creates or modifies a post.
7. Click **Test simultaneous use** to reopen the dedicated Chrome profile and rerun the overlapping browser/API checks. **Reconnect** uses the same verified capture flow when the session expires. **Cancel sign-in** stops capture without overwriting the previously stored session; that older session may itself be expired.

### Check your regular browser at the same time

Keep the Squarespace editor open in your regular Chrome window while you connect or run **Test simultaneous use**. Reload it and verify that you can still access the editor, then click **Test connection** in the app again. If either session fails, do not treat simultaneous use as confirmed; reconnect and report which side failed. The automatic overlap check covers the dedicated login browser and Rust requests. The app deliberately cannot inspect or certify your personal Chrome profile.

Local tests include actual installed Chrome reading HttpOnly fixture cookies and overlapping localhost browser/API requests, plus mocked cookie-rotation and failed-overlap cases. These do not prove that your live Google/Squarespace account accepts simultaneous use. That remains unverified until the account-specific checks above pass. Squarespace session expiry/rotation is still controlled by Squarespace; this is not a renewable Google OAuth grant for blog editing.

Google may reject sign-in with “This browser or app may not be secure” when Chrome is launched with remote debugging. Connect therefore separates ordinary interactive sign-in from the later debugging/session-capture phase. If the reopened verification window asks for Google login again, cancel and reconnect; do not weaken your Google account security settings. This approach still requires live account verification. See [Google’s supported-browser guidance](https://support.google.com/accounts/answer/7675428?hl=en).

### Storage, disconnecting, and troubleshooting

The backend stores its Squarespace cookie/crumb bundle under the `squarespace-auth` vault entry. It never returns cookies to frontend JavaScript or writes a plaintext cookie export. The dedicated browser profile is restricted to your OS user; Chrome maintains its own browser login data there, including any Google session you establish. Only cookies applicable to the configured Squarespace site are captured by the app. The normal Chrome profile and Gmail credentials are not read.

**Forget saved connection** clears the Squarespace encrypted-vault entries and app verification status. It does not sign out Google or erase Chrome's dedicated profile. A later Connect may reuse the browser's remembered sign-in. Session errors use Reconnect; network/rate-limit errors use Test connection again later. Closing the dedicated window or cancelling leaves authentication incomplete.

The **Manual session fallback** section retains the old cookie-header/CSRF inputs for troubleshooting. Manual values cannot bypass the simultaneous-use requirement. To obtain them, inspect an authenticated request in your normal browser's developer tools and copy only the Cookie header value and `x-csrf-token` value into their respective credential inputs. Never paste a full cURL command or network capture into Git. Automatic connection is the preferred path.

**Scope:** the Test button verifies authenticated collection reads and CSRF availability. **Schedule main episode on Squarespace** uses the recorded copy/image/save requests and preserves the existing footer. It saves state Scheduled with the selected future publication time and verifies both on readback. First test with a clearly named draft and inspect it in Squarespace. Live response shapes/readback still need verification because the supplied HAR omits response bodies. Parsha/Q&A writes remain unfinished. Successful authentication alone does not verify post writes.

Research and existing solutions: [squarespace-mcp's interactive Chrome session capture](https://github.com/timncox/squarespace-mcp), [its operational notes on per-site sessions and rotation](https://github.com/timncox/squarespace-mcp/blob/main/CLAUDE.md), and [Chrome's dedicated-profile requirement for debugging](https://developer.chrome.com/blog/remote-debugging-port). The app adapts the session-capture pattern through Rust CDP rather than using MCP/Playwright/Node at runtime.

## 4. Torah Anytime — automatic ingestion and explicit submission

The adapter uses the existing script's email/password login: `POST https://api.torahanytime.com/login` with `email`, `password`, and `base_url: https://torahanytime.com`. It saves the returned bearer token in the encrypted vault and uses it for authenticated requests. The Drive video is ingested automatically; lecture creation and final publication require an explicit Submit click.

1. Use the credentials for the Torah Anytime account that has the existing speaker/upload permissions. They are the credentials used by the private publishing workflow, not Google OAuth tokens.
2. Enter **Username (email)** and **Password** under Settings → **Torah Anytime**, clicking **Save credential** for each. Changing either removes the old saved session. Click **Sign in & test connection**: the app obtains a token and makes the read-only `GET /uploads` request. A successful result verifies login and upload-list access without creating a lecture.
3. Keep the private `docs/tatScript.gs` local for adapter development. Do not copy its credentials into source code or commit the script.
4. Under each series in Settings, choose **Default topic** and **Default subtopic**, and enter the **Torah Anytime speaker ID** and **language ID** from the existing workflow. Topics with no subtopics disable the subtopic selector. Changing a topic clears its previous subtopic. The selectors update the existing series configuration without changing projects, watermark, HD, intro, or other advanced settings.
5. In an episode's **Torah Anytime** panel, leave **Torah Anytime topic** on **Use series default**, or select an episode-specific topic and optional subtopic. Returning to the default clears the override. The reviewed selection is frozen in the submission snapshot; later changes are reported without resubmitting. **Advanced Torah Anytime configuration (JSON)** remains available for `projects` (default `[1]`), `shouldApplyWatermark` (default true), `shouldBeHd` (default false), and `shouldSkipIntro` (default false). Do not put passwords/tokens there. Invalid legacy IDs must be reselected from the dropdown before submission.
6. Select the video and thumbnail. After the Drive video upload completes, the app enables anyone-with-link reader access for that video (required by the ingestion service), verifies sharing, and automatically calls `POST /uploads/url-fetch` with a direct-download Drive link. Its stable upload name is based on the episode and Drive file IDs, so title edits do not restart ingestion. No lecture is created at this stage. The thumbnail is sent as the script's `FILE_photo` payload at lecture creation; it is not made public automatically.
7. Wait for the ingestion status to become complete, review the Torah Anytime panel, then click **Submit to Torah Anytime**. The backend freezes the reviewed metadata, calls `POST /admin/lectures`, saves its returned lecture ID, and calls `POST /uploads/{uploadId}/publish` with that ID and the processing flags. Both final calls require this explicit authorization.
8. Changes after the click are indicated but do not replace the saved snapshot or trigger resubmission. If the second call is rejected definitively, **Retry operation** resumes with the saved lecture ID. An uncertain write response requires remote review; it is not blindly repeated. Do not delete staged Drive files while ingestion is underway.
9. After the final `/publish` call succeeds, the submitted video remains in Google Drive. No Drive deletion step runs.

Tokens stay in the Rust backend and encrypted vault; no token is returned to the frontend. If a token includes JWT expiry information, the backend uses it to renew before expiry. Otherwise it reuses the token until the API rejects it with HTTP 401, then logs in and retries the read-only request once. Repeated rejection stops with an actionable error. HTTP 403 reports a permission problem rather than repeatedly logging in. **Forget saved session** removes just the token; forget the email/password fields too to remove saved login credentials.

The supplied private script contains no usable password, so no live login has been performed during development. Enter the password in the app, not in chat or a committed file. The authentication flow has local mocked-HTTP tests.

The bundled topic catalog comes from the user's `TAT Scraper/topics.json`: 68 topics and 290 subtopics. Only public IDs, names, and parent/child relationships are included in [src/data/torah-topics.json](src/data/torah-topics.json); lecture corpora, classifier models, embeddings, scripts, and credentials are not imported. Rust validation and the frontend share this file. The dropdowns work offline and do not run the scraper or classifier. This is a saved catalog snapshot, not a live taxonomy refresh; update it if Torah Anytime changes its topics. A subtopic must belong to the selected topic, or the backend rejects submission.

The saved Upload Media page confirms `desc`, `date_recorded`, and `schedule_publish`. The app sends the canonical UTC timestamp as `schedule_publish` when a date is set. It requires a matching timestamp from the lecture readback before calling `/publish`; if the server omits or changes it, submission stops with the saved lecture ID for review. These native scheduling semantics still need live verification. With no date set, the preview explicitly indicates immediate processing. No local publication scheduler is substituted.

## Before selecting media

The job system starts eligible uploads automatically after media selection. Configure accounts and controlled test destinations first; there is no general Publish button protecting you from an upload. Test connection buttons verify account access, not the complete publishing workflow. The code has mocked-HTTP workflow tests, but has not yet been verified against live test resources end to end.

For the first integration verification, use uniquely named B2 test objects, private YouTube test videos, and disposable Drive staging files. Leave existing production episodes alone. The app retains different audio revisions and does not automatically delete existing YouTube videos. After a filename rename, it deletes the recorded original B2 file version once the renamed copy and local reference are verified. Drive videos and thumbnails remain in Drive after Torah Anytime submission.

## Replacing or removing saved credentials

Use **Save credential** with a new value to replace a saved credential and **Forget** to remove that particular entry. Reconnecting Google replaces the corresponding stored authorization; revoking access in your [Google account's connections](https://myaccount.google.com/connections) invalidates the provider grant. Delete an unused Backblaze application key from its console to revoke it.

Workspace export includes episode metadata and non-secret configuration, but not encrypted-vault credentials or job upload session URLs. A different Mac needs its own authentication setup.

New episodes default to 09:00 publication time. The recording date/time sent to Torah Anytime uses the publication date/time and timezone; separate recorded-date inputs are not shown. Existing authorized submission snapshots remain frozen.

Rabbi Orlofsky’s default Torah Anytime speaker ID is **256** for all three local series. Q&A defaults to **Q&A Series (937)**; main-show and Parsha defaults have no Torah Anytime series. The series selector supports No series or Q&A Series. These IDs are distinct from topic/subtopic and project IDs. Existing explicit settings are preserved; missing speaker and Q&A series settings receive these defaults. A selected series is included in the immutable submission snapshot and must match the lecture readback before `/publish`. The user supplied these IDs; [the public series endpoint](https://api.torahanytime.com/series/937) confirms its speaker and category.

Backblaze filename renames use server-side copy, persist and verify the new reference, then queue **Backblaze original file cleanup**. Cleanup checks both exact file IDs, filenames, bucket, episode/media ownership metadata, byte counts, and matching SHA-1 checksums before calling [`b2_delete_file_version`](https://www.backblaze.com/apidocs/b2-delete-file-version) for the original ID/name. Removal is read back before recording success. It only targets known same-audio rename sources; different audio revisions and local files remain. A cleanup retry reconciles an already-missing original without copying or uploading again. The application key needs `deleteFiles` as well as read/write access; retention and legal holds are not bypassed.
