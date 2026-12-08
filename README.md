# TVCon

TVCon is a GPL-2.0 IPTV desktop application for live television, movies and series.
Playback uses an external mpv player. The Angular frontend and Tauri/Rust backend
support M3U and Xtream sources, pre-import category analysis and selected-category imports.

## Development

Install Node.js/npm, Rust and the platform's Tauri prerequisites. Playback requires mpv;
recording/download tools may also require ffmpeg and yt-dlp.
Use npm with the maintained `package-lock.json`; the stale second package-manager lock was removed.

```sh
npm ci
npm run tauri -- dev
```

The Angular project is `tvcon`; production output is `dist/tvcon/browser`, matching
`src-tauri/tauri.conf.json`.

```sh
npm run ng -- build --configuration production
cargo check --locked --manifest-path src-tauri/Cargo.toml
cargo test --locked --lib --manifest-path src-tauri/Cargo.toml
node tests/series-state.cjs
node tests/player-safety.cjs
```

TVCon uses application identifier `de.tvcon.app` and separate runtime directories via
`ProjectDirs::from("de", "tvcon", "tvcon")`. Existing installations of other applications
are not migrated or modified. Default recordings use the `tvcon` folder under Videos.

## Player settings and privacy

Global MPV Parameters are appended last, allowing explicit overrides of TVCon defaults.
Live-TV disables automatic playlist looping and resume; VOD retains position saving.
The optional safe player diagnostics setting is off by default and records only status classes.
User-supplied mpv log-file options are handled directly by mpv, outside TVCon's output redaction.
Do not share unredacted external player logs or provider credentials.

## License

See [LICENSE](LICENSE) and [license and upstream attribution](legal/ATTRIBUTION.md).
No TVCon store listing or published container image is claimed by this development checkout.
