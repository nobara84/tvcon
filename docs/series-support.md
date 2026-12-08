# Native M3U series

The parser in `src-tauri/src/series_parser.rs` is shared by the M3U converter used
for analysis and import. It accepts a non-empty title followed by whitespace and
a terminal `S<number>E<number>` marker. S/E are case insensitive; whitespace is
optional inside the marker. Seasons contain 1–4 digits and episodes 1–6 digits.
Season 0 is accepted for specials; episode 0 and incomplete markers are rejected.
Text after the marker is intentionally unsupported. Words such as “Series” or
“Staffel”, group names, language codes and stream extensions do not trigger series
detection. Non-episodes retain live/movie classification by stream extension.

Provider `tvg-name` or the EXTINF display title supplies detection metadata even
when the existing `use_tvg_id` preference displays an opaque ID. Original channel
names, URLs and HTTP headers remain in the existing channels table.

Series use media type 2. A migration adds `m3u_series`, one small catalogue record
per source/normalized title/normalized provider group, including artwork and a
series favorite flag. The existing `series_id`, `season_id`, `episode_num`, and
`seasons` table supply the hierarchy; episodes are not copied. Whitespace is
collapsed in derived titles and grouping keys. Prefixes are retained in identity,
so DE and EN versions stay separate. Punctuation and distinct provider groups
remain distinct.

Composite channel indexes support series/category and series/season/episode
lookups. Groups are unique by name, source and media type, including the existing
uniqueness of custom groups with a null media type. Legacy M3U movie category
selections are copied to their series counterparts once during migration; Xtream
selections are unchanged. Empty selections still mean unrestricted import.
Existing streams are reclassified on the next source import/refresh, not during
startup. There is no database deletion or expensive startup playlist scan.

The catalogue survives source refresh so native series IDs and favorites remain
stable. Unreferenced catalogue entries are pruned after a successful M3U import.
Deleting a source also removes its catalogue. Series favorites never modify an
arbitrary episode favorite. They appear under **Favoriten → Serien**; the existing
channel/movie/episode favorite view remains available separately.

The series UI queries 36 records at a time and virtualizes cover rows, seasons
and episodes. SQL sorts seasons and episodes numerically without assuming
contiguous numbering. Search is backend-driven and returns series cards. Existing
Xtream series cards are included and reuse the existing lazy episode-fetch path.
Episodes use the existing channel tile and mpv/playback IPC, including favorites,
downloads, context menus, cancellation and error handling. Escape returns from
series details; arrow navigation follows the responsive grid.

## Checks

```sh
node tests/series-state.cjs
npx tsc -p tsconfig.app.json --noEmit
npx tsc -p tsconfig.spec.json --noEmit
npx ng test --watch=false --browsers=ChromeHeadless --include='src/app/home/*.spec.ts' --include='src/app/series-library/*.spec.ts'
npx ng build --configuration production
cd src-tauri
cargo check --locked
cargo test --locked
```

The Node runner executes actual Jasmine state specs using installed dependencies
and Node 22, without browser DOM tests, Tauri IPC, provider data, or network
requests. Karma remains the browser test path.

## Manual verification

Start with `npm run tauri -- dev`. Open an existing database, re-analyze the real
M3U source and review DE/EN and media-type selections before refreshing/importing.
Check that episodic categories move to Serien while mixed categories can exist
under both media types. Inspect Andor across seasons, noncontiguous episodes,
whitespace variants, missing artwork, 4K density and rapid search/category/season
changes. Play an episode, exercise its context menu, and verify native series and
episode favorites independently. Refresh the source and verify series favorites
persist. Confirm movie browsing, Live-TV and VPN/network status behave as before.

No full-provider memory benchmark or real playback verification is performed by
the synthetic tests. Variants with punctuation differences, different languages,
or distinct provider groups are intentionally not merged. Individual duplicate
streams remain visible; duplicate pages/records are filtered by identity in the UI.
