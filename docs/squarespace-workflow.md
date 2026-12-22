# Squarespace duplication workflow

Site: `https://rabbiorlofsky.squarespace.com`. Continue using an existing post as the template; do not reconstruct the post from a generic HTML template. Preserve all unedited layout, content, metadata, and notes.

| Series                  | Collection                 |
| ----------------------- | -------------------------- |
| The Rabbi Orlofsky Show | `5bbbdc809140b782d10ee6ca` |
| Parsha in Five          | `6532427c1e4e165c21ce126b` |
| Q&A                     | `6907ad7a8018e44e0f4eacda` |

Start in Website → Pages → collection. Open the most recent appropriate episode, Edit → Duplicate. An optional template ID in Settings selects a specific source; otherwise use a recent existing post. The read-only inspector chooses the latest published post by `publishOn` (falling back to `addedOn`) among the latest 20 returned records. A configured template ID is read directly. It never makes a duplicate or a remote change.

## Fields to change and preserve

| Field                    | Main show                                                                | Parsha in Five / Q&A    |
| ------------------------ | ------------------------------------------------------------------------ | ----------------------- |
| Content post title       | `Title (Ep. NUMBER)`                                                     | Title                   |
| YouTube embed            | Replace the video ID in the existing iframe; preserve its attributes     | Same                    |
| Audio Content link       | Verified Blubrry tracked audio URL                                       | Same                    |
| Audio Content title      | Episode title                                                            | Same                    |
| Audio artist and Design  | Preserve                                                                 | Preserve                |
| Podcast title            | Updated episode title                                                    | Updated episode title   |
| Podcast subtitle         | Preserve                                                                 | Preserve                |
| Podcast summary          | Sponsorship note, blank line, videographer credit                        | Preserve                |
| Podcast episode notes    | Identical to summary                                                     | Preserve                |
| Podcast episode type     | Full                                                                     | Preserve template       |
| Podcast season           | Blank                                                                    | Preserve template       |
| Podcast episode number   | The main episode's number, never blindly increment                       | Do not add one          |
| Podcast duration         | Blank                                                                    | Preserve template       |
| Podcast explicit content | Off                                                                      | Preserve template       |
| Podcast file size        | Actual uploaded audio byte count, decimal digits with no commas          | Same                    |
| Content text block       | Replace only the top sponsorship section; keep the complete footer below | Preserve existing notes |
| Options image            | Replace the duplicated image with this episode's thumbnail               | Same                    |
| Options post URL         | Generated/overridden slug                                                | Same                    |
| Options author           | Preserve                                                                 | Preserve                |
| Options source URL       | Blank                                                                    | Preserve blank          |
| Options excerpt          | Sponsorship note                                                         | Preserve                |
| Publication              | Native scheduled date/time, then **Save**; if no date, keep draft        | Same                    |

Never click **Save & Publish**. A schedule must be read back from Squarespace before reporting it as verified. Duplication must create a new post ID; changes must never target the original template. Preserve a returned duplicate ID before subsequent saves and never automatically repeat an ambiguous duplicate request.

## Separate text destinations

**Full show notes** are episode data used only in the generated full video description for YouTube and Torah Anytime. The existing full-description override remains supported. Squarespace's short blurb is derived independently from the sponsorship note and videographer credit; full show notes and full-description overrides never enter its podcast summary, notes, or excerpt.

Videographer credit:

> For videography bookings, contact Yaakov Shlomo on WhatsApp: +972 55-551-6236

The excerpt uses the sponsorship note alone. The credit is configurable per series. It is included in the main podcast summary/notes; the Content footer already contains it, so changing the sponsor at the top must not append a second copy of the footer or credit.

## Main Content footer supplied by the user

Preserve this entire section after the sponsorship note. The existing duplicated rich-text block is authoritative: keep its formatting and links instead of replacing it wholesale with this Markdown copy.

📝 Submit your question: <https://rabbiorlofsky.com/qa>

\~\~\~

🟢 Join the “Rabbi Orlofsky Show” WhatsApp group: <https://tinyurl.com/rabbiOrlofsky>

\~\~\~

Follow Rabbi Orlofsky around the web!

🎙 Live online shiurim: <http://rabbiorlofsky.com/live>

📖 Meaningful Tefila series: <http://rabbiorlofsky.com/tefila>

📅 Event schedule: <https://rabbiorlofsky.com/events>

✉️ Send feedback: <https://rabbiorlofsky.com/contact>

🤗 Sponsorships: <https://rabbiorlofsky.com/sponsor>

📣 Live speaking engagements: <https://rabbiorlofsky.com/book-events>

For videography bookings, contact Yaakov Shlomo on WhatsApp: +972 55-551-6236

Other platforms:

- <https://torahanytime.com/#/speaker?l=256>
- <https://facebook.com/rabbiorlofsky>
- <https://twitter.com/RabbiOrlofsky>
- <https://youtube.com/rabbiorlofsky>

\~\~\~

"The Rabbi Orlofsky Show Theme”

Composed and Performed by Lenny Solomon

Learn more at <https://rabbiorlofsky.com/music>

## Main-show HAR mapping and implementation

The supplied main-episode HAR confirms these requests:

| Action                                     | Request                                                                                                                                                                                                                            |
| ------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Read original/duplicate                    | `GET /api/content/blogs/{collection}/text-posts/{itemId}`                                                                                                                                                                          |
| Duplicate as draft                         | `POST /api/content/copy/item?sourceId={sourceId}&copyWorkflowState=4` with `{}`                                                                                                                                                    |
| Remove duplicate's prior image association | `DELETE /api/content/blogs/{collection}/text-posts/{duplicateId}/main-image` with `crumb` and `itemId` query parameters                                                                                                            |
| Upload replacement image                   | `POST` to that `main-image` endpoint, with a CSRF crumb and multipart fields `process`, `contentType`, `isWordpressXmlFile`, `recordType`, `collectionId`, `replaceItemId`, `imageDestination`, `fileName`, `fileSize`, `Filedata` |
| Save edited draft                          | `PUT /api/content/blogs/{collection}/text-posts/{duplicateId}` with the edited post JSON and `workflowState: 4`                                                                                                                    |
| List source posts                          | `GET /api/content/blogs/{collection}/posts`                                                                                                                                                                                        |

The captured body has a `body.layout.rows[].columns[].blocks[]` layout. The YouTube iframe is `website.components.embed.value.html`. The audio block is `website.components.audio.value`, with `audioAssetExternalUrl`, `audioAssetLength`, `title`, `iTunesTitle`, `iTunesEpisode`, `iTunesSummary`, and the rich-text `iTunesEpisodeNote`. Main-show sponsorship and the complete footer are **separate text blocks**. The mapper replaces the block immediately before the recognizable footer and preserves the footer block exactly. Unknown fields, artist, author, subtitle, design/transforms, categories, tags, and unedited blocks are preserved.

All series queue Squarespace scheduling automatically after editing settles and the required title, future publication time, verified audio and YouTube video, and thumbnail are present. There is no separate post button; missing requirements appear in the editor and progress appears in Platform activity. Failed operations can be retried there. It checks YouTube ownership, validates the template layout, copies once, persists the duplicate ID, replaces the duplicate's image, re-reads its current image metadata, and saves the mapped post. Refetching image metadata avoids copying the old cover URL back over the newly uploaded image. Success requires readback of scheduled state `2`, equivalent `publishOn` timestamps to the second, fields, body layout, and image metadata. The original source post is never the update target. Duplicate requests while pending/running are rejected; known duplicate/image checkpoints are reused after later failures. An uncertain copy response is held for remote review instead of automatically copying again.

The supplied export contains request bodies but **no response body text**. Response shapes and full live behavior therefore remain unverified. The implementation accepts only a clearly identified new duplicate, a full matching post, and matching readback; unexpected responses stop with the saved checkpoints. A synthetic fixture preserves the recorded block schema while replacing account/content IDs, URLs, and text. Tests use only local HTTP fixtures; no production draft was created or changed during development.

The additional scheduled-save recording confirms `workflowState: 2` and `publishOn` in epoch milliseconds. Duplication still starts in draft state `4`; the final PUT sets state `2` and the app’s selected future publication instant. Missing/past times are blocked before queueing and again before saving. Owned duplicates may be updated while draft, future scheduled, or published. Before changing a published post, read its live state and retain `workflowState: 1` and its exact original `publishOn`; the editor’s publication date and time do not apply to that update. Update the title, audio title and verified Backblaze tracked link, thumbnail, and existing Squarespace description fields in place, without making another duplicate. Title edits wait for the audio rename and verified URL before updating Squarespace. Published updates require content, image, published-state, and original-timestamp readback. Main-show sponsorship, podcast summary/notes, and excerpt keep their existing mapping; full video show notes remain separate. The recorded timestamp `1798527600000` is December 29, 2026 at 02:00 Eastern, despite the intended 09:00; the app converts its explicit timezone selection instead of copying that example timestamp. Parsha in Five and Q&A use the same validated embed/audio layout while preserving existing text, excerpt, summary, episode notes, and podcast settings. Unsupported layouts are rejected before duplication or saving.

Connection repair reuses a verified encrypted session or checks the saved session in app-owned Chrome with simultaneous browser/native reads before retry. Authentication failures pause the job without consuming retries. The encrypted credential password dialog opens on startup; Work offline leaves credential-dependent jobs paused.

Source discovery now uses the complete `fields` projection from the successful browser recording. Failed reads report the HTTP status and endpoint path, excluding query strings and raw provider bodies. HTTP 401/403, login-required JSON, and CSRF rejection pause for authentication; HTTP 429 and server errors use bounded retries. Other failures retain source/duplicate checkpoints and identify the failed read instead of a generic draft-read error.

### Schedule readback diagnostics

The episode's **Check saved schedule** button reads its existing duplicate without
saving it. Requested and saved times are displayed in the episode timezone, with
raw `publishOn` and the difference in seconds. Save diagnostics record both raw
timestamps and the selected timezone. Verification accepts equivalent JSON numeric
representations and differences within the same second; a whole-second or larger
schedule change still fails. This avoids treating retained subsecond timestamp
precision as a different publication time. Timezone offsets are never corrected
with a fixed-hour subtraction.

Backblaze audio renames retain the original file until a live read of an existing Squarespace post confirms its saved audio link exactly matches the new URL. Unreadable posts, missing or ambiguous audio blocks, and different links block deletion. Cleanup checks again immediately before deleting each original file version. Before the first Squarespace post exists (including when audio arrives before the YouTube video), renaming and cleanup proceed without waiting for Squarespace.
