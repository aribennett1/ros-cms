# Squarespace duplication workflow

Site: `https://rabbiorlofsky.squarespace.com`. Continue using an existing post as the template; do not reconstruct the post from a generic HTML template. Preserve all unedited layout, content, metadata, and notes.

| Series                  | Collection                 |
| ----------------------- | -------------------------- |
| The Rabbi Orlofsky Show | `5bbbdc809140b782d10ee6ca` |
| Parsha in Five          | `6532427c1e4e165c21ce126b` |
| Q&A                     | `6907ad7a8018e44e0f4eacda` |

Start in Website → Pages → collection. Open the most recent appropriate episode, Edit → Duplicate. An optional template ID in Settings selects a specific source; otherwise use a recent existing post. The current read-only inspector chooses the newest `addedOn` among the latest 50 returned records. It never makes a duplicate or a remote change.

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

## Implementation status

The CMS now has the collection defaults, independent text fields, a per-episode field/preservation preview, and **Inspect current Squarespace template**. Inspection uses authenticated GET requests and saves the existing full post locally in SQLite's `squarespace_templates` table, without cookies or tokens. It requires the verified Squarespace session and may still fail if this site's private read endpoint differs. Latest-template selection and field shapes need live verification on this site.

Actual Squarespace duplication, iframe/audio-block mutation, thumbnail replacement, post save, and native scheduling remain unfinished. The app explicitly labels them as unimplemented. Inspection is the next step toward mapping the site's real payloads; neither preview success nor successful sign-in means a draft has been created.
