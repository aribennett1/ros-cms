# Rabbi Orlofsky Publishing CMS

A personal macOS desktop publishing utility built with **Tauri 2, Rust, TypeScript, HTML, and CSS**. One editor and one canonical episode model support the main show, Parsha in Five, and Q&A.

The Rust backend owns SQLite persistence, encrypted credential storage, API requests, media streaming, and persistent background jobs. The frontend handles presentation through Tauri commands and events. There is no hosted backend, cloud database, browser extension, or separately installed runtime required by the eventual `.app`. A temporary loopback listener is used during Google OAuth. The Squarespace connection also uses Chrome’s temporary loopback-only debugging endpoint for its dedicated login profile.

## Development

Requires Node.js, Rust with `rustfmt` and Clippy, and Xcode Command Line Tools on macOS. These are development tools; users of the packaged app do not install them.

```sh
npm install
rustup component add rustfmt clippy
npm run tauri -- dev
```

Google connections require a **Desktop application** OAuth client with YouTube Data API v3 and Google Drive API enabled. Configure the client ID in Settings and its client secret in the encrypted vault through the app. Authorization opens the system browser, uses PKCE, and stores refresh/access tokens in the encrypted vault. Backblaze keys and Torah Anytime credentials are entered through Settings and stored in the encrypted vault. Squarespace uses **Connect Squarespace** with installed Chrome and Continue with Google. Sign in in the ordinary dedicated Chrome window, then quit that Chrome instance (Command-Q); the app reopens it for verification. Its cookie/crumb bundle is saved in the encrypted vault only after concurrent browser/API verification and a final backend check. **Test connection**, **Test simultaneous use**, and **Reconnect** are available. Your live account’s simultaneous-use behavior still needs the checks in setup.md.

For step-by-step credential setup, see [setup.md](setup.md).

## Checks and packaging

```sh
npm run typecheck
npm run lint
npm run format:check
npm run test:rust
npx playwright install chromium
npm run test:browser
npm run lint:rust
npm run tauri -- build --bundles app
```

The local build targets the current Mac architecture (Apple Silicon on this machine). The application bundle is generated in `src-tauri/target/release/bundle/macos/`. It is unsigned initially; macOS Gatekeeper may require explicit approval in System Settings → Privacy & Security. Signing, notarization, Windows 7 support, and automatic updates are not part of the initial build.

## Formatting and the pre-commit hook

`npm install` activates Husky. Before a commit:

- **Prettier** formats staged TypeScript, JavaScript tooling, HTML, CSS, JSON, Markdown, and YAML.
- **rustfmt** formats staged Rust files without recursively changing unrelated module files.
- **Clippy** checks the Rust project with warnings treated as errors when Rust source or Cargo manifests/lockfiles are staged.

The hook adds rustup's standard binary directory to PATH for GUI Git clients. Use `npm run format` and `npm run format:rust` to format manually. Do not use a Prettier Rust plugin; Rust's own tools are authoritative for Rust code.

## Current implementation status

Implemented foundations include the Rust episode/series model, shared deterministic formatting, timezone conversion with DST validation, SQLite records, the encrypted vault credential commands, native media selection, persistent deduplicated jobs, bounded retries, recovery markers for uncertain resource creation, and a TypeScript interface migrated from the original browser prototype.

Rust adapters contain streamed B2 uploads, ownership/collision checks, server-side copying, Google desktop OAuth, refresh handling, resumable YouTube/Drive uploads, and Squarespace browser-session capture/read-only verification. This code still needs controlled live integration testing. It must not be treated as a fully verified publishing workflow.

Torah Anytime now authenticates with the encrypted vault credentials, automatically ingests the shareable Drive video, waits for import completion, and requires **Submit to Torah Anytime** before creating a lecture and calling `/publish`. Submission snapshots, upload/lecture IDs, retry checkpoints, duplicate prevention, and post-authorization change indicators are persisted. After submission, edits prepare one new import from the existing Drive video. Further title, description, and thumbnail edits reuse that prepared import. Missing or trashed Drive video and thumbnail files are restored from the selected local files with fresh upload checkpoints before ingestion. **Submit to Torah Anytime** saves the reviewed metadata and replaces the video on the existing lecture ID; it never creates a second lecture for an edit. Replacements whose episode schedule is in the past omit `publish_by_date` and process immediately; future schedules are retained. Scheduled submissions require matching remote timestamp readback before `/publish`. The submitted video remains in Google Drive after publication. No production episodes have been modified; the workflow is tested with mocked HTTP and still needs controlled live verification.

Remaining work includes B2 multipart upload/copy and remaining cleanup for superseded audio revisions, live verification of Squarespace main-show scheduling and other-series mappings, Drive filename synchronization, YouTube playlist/schedule readiness, and live verification of Torah Anytime ingestion and native scheduling. See [setup.md](setup.md) for account and series configuration.

## Local data and generated files

SQLite is stored in Tauri's application data directory (`~/Library/Application Support/com.rabbiorlofsky.publisher/` on macOS). Media references point to the selected local files; large media is streamed from disk rather than copied into the frontend or loaded entirely into memory. Keep the application running during uploads. Native publication schedules, once verified, must run on the destination after the app closes.

`src-tauri/target/` contains compiled dependencies, test executables, and build caches. `node_modules/` contains frontend development dependencies. Both are gitignored and reproducible; neither is source code to commit. Cargo.lock and package-lock.json are retained for reproducible builds. `src/types/` is generated from Rust types by the Rust tests. Squarespace browser state stays outside the repository in the private application-data profile; backend session secrets stay in the encrypted vault. The app uses installed Chrome for that connection and does not bundle a browser runtime.

The original browser JavaScript implementation has been removed. npm remains only for the TypeScript build, Tauri CLI, and development checks.

**Never commit or bundle `docs/tatScript.gs`.** It contains private integration material, is gitignored, and is excluded from formatting. Credentials, tokens, and session cookies must stay out of source control and logs. Workspace exports omit the encrypted vault credentials and job upload sessions.

## Optional installed-Chrome checks

On a Mac with Google Chrome installed, run:

```sh
cargo test --manifest-path src-tauri/Cargo.toml chrome_smoke -- --ignored --test-threads=1
```

These use isolated headless profiles and local fixtures, without real Google/Squarespace credentials. The simultaneous check requires Chrome and Rust to issue overlapping HTTP requests. Live account verification must still be performed through Settings; neither cookie capture nor unit-test success alone establishes that your normal browser and CMS can use Squarespace together.

The episode editor supports **Remove from this Mac…** to permanently delete the episode’s staged Drive video and thumbnail (including files in Trash), then remove local records and queued jobs. Published posts, other platform uploads, and source media are retained. Settings offers an **encrypted credential file** unlocked once per app session. See [setup.md](setup.md).

Full show notes/video descriptions and the short Squarespace sponsorship blurb are separate. Squarespace's duplication rules, collection IDs, preserved footer, preview, and read-only template inspector are documented in [docs/squarespace-workflow.md](docs/squarespace-workflow.md). Main-show duplication, block mapping, thumbnail replacement, and scheduled save/readback are implemented from the supplied HAR, behind an explicit **Schedule main episode on Squarespace** action. Live response handling still needs verification; Other-series writes remain unfinished.

Torah Anytime now has linked topic/subtopic dropdowns for series defaults and per-episode overrides. The bundled TAT Scraper catalog supplies the IDs; the backend validates parent/child relationships and freezes the reviewed selection when submitting. See [setup.md](setup.md#4-torah-anytime--automatic-ingestion-and-explicit-submission).

## Automatic Shorts

The **Shorts** screen discovers public vertical videos from the connected Rabbi
Orlofsky channel at startup and every 15 minutes while the app is running. The
first check covers the previous seven days; later checks resume from the last
successful discovery, including after extended downtime. YouTube owner access is
required for original video dimensions and rotation metadata.

Shorts download automatically at 720p into `~/Downloads/ROS Shorts/`, retaining
DownloadAll's descriptive filename with a YouTube ID suffix to prevent name
collisions. Transfers use hidden temporary files, verify the MP4 container before
publication, and recover completed files after an interrupted database checkpoint.
No thumbnails, transcoding, or additional media tools are needed for Shorts.

After downloading, Shorts automatically import into the existing Torah Anytime
**upload bucket**, using the saved Torah Anytime credentials and a fresh
DownloadAll URL through the existing URL-fetch ingestion endpoint. Shorts never
create a lecture, submit metadata, or call the publish endpoint. Upload IDs and
request checkpoints are stored separately from episode jobs; retries reconcile
accepted or uncertain requests before any new import. **Retry Torah Anytime
upload** retries a failed ingestion without downloading the local MP4 again;
**Recheck upload** only reconciles an uncertain prior request.

Downloaded, unprocessed Shorts produce a red sidebar indicator and a native
macOS Dock count, including while minimized or unfocused. Opening Shorts does not
clear notifications. Use **Show in Finder**, **Retry download**, and **Mark
processed** as needed; only manual acknowledgment clears the notification count.
The credential vault must be unlocked for discovery, downloads, and ingestion.
Quitting the app stops background work; minimizing it allows work to continue.

The DownloadAll resolver and complete MP4 transfer were live-verified with the
user-provided Short on December 31, 2026. Torah Anytime's acceptance of DownloadAll
tunnel URLs still needs live verification with an unlocked account; mocked tests
cover import completion, restart recovery, and duplicate prevention. Native Dock
appearance while minimized also requires a running desktop-app check.

Run `cargo test --manifest-path src-tauri/Cargo.toml live_downloadall_transfer -- --ignored --nocapture`
to repeat the network transfer smoke test. It downloads the user-provided example
into a temporary directory and removes it after verification.

Shorts diagnostics are included in **Settings → Export sync diagnostics** (format
version 3). The export contains a `shorts` snapshot with poll boundaries, request
and completion times, progress, counts, saved download/ingestion checkpoints, and
errors. Events with `operation: "shorts"` trace manual sync requests, vault pauses,
YouTube requests and playlist pages, each candidate's original dimensions and
rotation, classification decisions, DownloadAll resolution and transfers, Torah
Anytime ingestion, and notification updates. Credentials, signed media links,
local file paths, descriptions, and raw provider responses are excluded from the
Shorts diagnostics.

An omitted/default stream rotation is interpreted as no rotation; explicit
unsupported rotation or unavailable dimensions defer that video for another
check. Healthy qualifying videos are saved immediately even if another candidate
has incomplete metadata or a later request fails. The successful-poll checkpoint
stays in place until unresolved metadata recovers, so retries cannot skip those
videos. Already discovered IDs retain their download and ingestion checkpoints.
