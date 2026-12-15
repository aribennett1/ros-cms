# Integration status after the desktop pivot

The current architecture is Tauri 2 + Rust + TypeScript, SQLite, and macOS Keychain. The former independent-origin browser CORS blockers do not apply to Rust HTTP requests. No hosted helper, browser automation runtime, extension, or cloud database is introduced.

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

The saved JavaScript assets contain no matching scheduling or lecture-payload implementation. The form proves the names and local input format, but not the final authenticated request, API timezone interpretation, or actual native scheduling behavior. Recorded time must stay independent of publication time. The episode model contains separate recorded date/time fields, and the preview consumes the canonical description and publication instant.

No Playwright runtime has been added. Use direct backend HTTP where possible; authenticated request capture may establish the remaining payload details. Torah Anytime submission remains disabled until media ingestion, native scheduling semantics, and response reconciliation are verified. Never automatically resubmit after editing metadata.

## Safety and verification boundaries

Routine tests use local data only. No production episode, lecture, B2 object, or video has been modified. Uncertain resource creation is persisted for review rather than blindly repeated. Successful metadata snapshots and remote IDs must be retained across retries. Backend completion reloads the latest SQLite episode to preserve edits made during uploads.

Remaining work is documented in README.md. Any live verification must use unpublished Squarespace drafts, private YouTube videos, uniquely named B2 objects, and controlled staging files. No real publishing credentials are required for local formatting, linting, unit tests, or packaging.

References: [Tauri architecture](https://v2.tauri.app/concept/), [Google desktop OAuth](https://developers.google.com/identity/protocols/oauth2/native-app), [B2 copy](https://www.backblaze.com/apidocs/b2-copy-file), [Squarespace research repository](https://github.com/timncox/squarespace-mcp).
