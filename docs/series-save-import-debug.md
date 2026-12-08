# Series selection save/import investigation (2026-10-05)

No commit was made. The existing development database was opened read-only; all write experiments used a private SQLite backup under `/tmp`.

## Confirmed failure and remaining uncertainty

The development database has `PRAGMA user_version = 10`, but `m3u_series` still has the earlier columns `id, source_id, name, image` and `UNIQUE(source_id,name)`. The current importer requires `group_key`, `favorite` and uniqueness by `(source_id,name,group_key)`. Editing migration 10 does not run it again on an already migrated database.

The failing operation is `attach_episode`'s `INSERT INTO m3u_series(source_id,name,group_key,image) ... ON CONFLICT(source_id,name,group_key)`. On the private backup SQLite returns `table m3u_series has no column named group_key`. This is reproduced with 5,084 selected series categories and existing movie selections.

This proves a backend defect, but does **not** conclusively identify the user's original immediate generic UI rejection: the previous importer swallowed per-entry database errors. The old UI also discarded every rejection from source update, selection replacement and download/import. No original backend exception was captured. A provider GET reachability check timed out; an end-to-end live download cannot therefore be claimed as verified. A UI retry now identifies the stage safely.

## Traced paths

For an existing source, `CategorySelectionComponent.save` invokes `update_source` first, then `set_source_category_selections`. Rust updates the source through `sql::update_source`; category replacement runs through `sql::do_tx` and `category_selection::replace`: validate, DELETE this source's selections, deduplicate, insert one row per statement, commit. Errors roll back the replacement.

A new source uses `create_source_with_categories`, with source creation and initial selections in one transaction.

Save plus import additionally invokes `import_source_categories`, loads saved source configuration, and calls `utils::refresh_source`. For M3U links this downloads to the cache and calls `read_m3u8`. The importer starts one SQLite transaction, reads preserve state, wipes this source's imported records, loads the saved selection set, parses and filters entries, creates media-specific groups, attaches selected episodes to the series catalogue/seasons, inserts channels/headers, prunes stale series, restores preserve state, ANALYZEs and commits. `last_updated` is updated after successful refresh.

## Database inspection

Original selection counts: LIVE 137, MOVIES 5,090, SERIES 5,130; total 10,357. Duplicate selection identities: zero. Foreign-key violations: zero. The series catalogue is empty. Existing imported channel counts: LIVE 3,947 and MOVIES 174,001.

Replacement uses four SQLite bind parameters per INSERT, regardless of the selection count. Selection filtering uses a Rust hash set, not an SQL IN clause. No selection-size parameter limit, primary-key collision, or foreign-key failure was reproduced. The same raw group can be selected separately for movie and series media types. Media type 2 is accepted by validation and the selection schema.

## Fix

Migration 10's original catalogue shape is retained; a new transactional migration 11 upgrades the actual table. The migration supports both the early and expanded version-10 shapes, preserves catalogue IDs, images, existing favorites and selection rows, derives/normalizes the legacy group key, and installs the existing intended group uniqueness index. Fresh databases also reach the current shape through migrations 10 and 11. Failed migration rolls back schema and user_version.

SQLite errors while importing groups, series, channels or headers now escape the per-entry helper, causing the import transaction to roll back. Malformed playlist entries remain skippable. Preserve-query failures no longer silently discard preservation state. Download cache writes use write_all.

Backend diagnostics are static stage identifiers plus SQLite extended error codes, HTTP status/timeout/connection classifications, or IO error kinds. They are printed to stderr and returned over IPC. Raw errors, URLs, provider values, headers and credentials are excluded. The frontend displays only allowlisted diagnostic forms and distinguishes a failed save from a successfully saved selection followed by a failed import.

No series detection changes or UI redesign were made for this investigation. The original database needs no manual reset or repair; migration 11 runs at the next application startup. Network/download failures, if present, remain separate from schema repair.

## Verification

- Save-only source update and replacement of all 10,357 selections on the backup: passed.
- Explicit production importer run on the private migrated backup with the cached provider M3U: passed in about 119 seconds. Result: LIVE 3,072, MOVIES 31,617, SERIES 143,259, total 177,948. All 10,357 selections preserved; foreign-key violations zero. This verifies the cached data and existing selections, not a fresh provider download or the user's current unsaved dialog state.
- Regression: 5,084 selected series categories plus 5,084 movie selections; old schema fails, upgraded schema imports all selected episodes, injected channel-insert failure rolls back imported records and retains selections.
- Fresh database and both version-10 shapes; repeat migration; preserved catalogue IDs/favorites/selections: passed.
- Failed migration restores schema/version/selections: passed.
- Diagnostic redaction and frontend save-only/save-plus-import/save-failure/import-failure state tests: passed.
- Rust formatting of touched Rust files: passed.
- `cargo check --locked --manifest-path src-tauri/Cargo.toml`: passed.
- `cargo test --manifest-path src-tauri/Cargo.toml`: 36 passed, one private-copy test ignored by default; that test was explicitly run successfully.
- `npx tsc --noEmit -p tsconfig.app.json` and `tsconfig.spec.json`: passed.
- `node tests/series-state.cjs`: 40 focused state specs passed, including category dialog coverage.
- `npx ng build --configuration production`: passed with existing bundle/CSS budget warnings.
- Focused Karma category tests: bundle compiled, execution unavailable because ChromeHeadless binary is missing (sandbox port restriction was retried with approval).
- `git diff --check`: passed.

Files additionally changed for this investigation: `src-tauri/src/lib.rs`, `m3u.rs`, `sql.rs`, existing untracked `series_library.rs`; `src/app/category-selection/category-selection.component.ts` and its spec; existing untracked `tests/series-state.cjs`; this report. Earlier series-support changes remain uncommitted.
