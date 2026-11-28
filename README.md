# Foxhole Mod Manager

A native desktop mod manager for [Foxhole](https://www.foxholegame.com/) graphical mods (`.pak` files).
Windows and Linux (Steam / Proton). English and French.

- **Sources**: itch.io pages, GitHub releases, direct links, local files. A list of known mods is
  downloaded from [`sources.json`](sources.json) in this repository at startup (it is not compiled
  into the app), and you can add your own sources and extra lists.
- **Updates**: checks every installed mod at startup and updates on one click. When a mod ships
  several variants or components, the ones you picked are remembered and matched again in new
  versions even when the author renames the files (`COMPASS v1.2.1` → `COMPASS v1.3`). If a variant
  disappears, the mod is flagged and you choose again; nothing is guessed.
- **Load order**: reorder mods; the app names the files `War-WindowsNoEditor_<NNN>_<name>.pak` so the
  game loads them in that order (top of the list wins). Conflicts (two paks replacing the same
  asset) are listed with the winner.
- **Game updates**: the app reads the index of every pak (no extraction) and remembers the base-game
  version of each asset a mod replaces. After a Foxhole update it tells you exactly which mods
  override assets that the update changed. Mods are never disabled automatically: you check them in
  game and click *Works fine*.
- **Manual mods**: paks you installed yourself stay untouched. They are listed (with conflicts and
  game update impact) and can be disabled (moved out of the game folder) or deleted.
- **Self-update** from this repository's releases, with a per-user Windows installer.

## itch.io

Without an API key, free and pay-what-you-want projects are downloaded through their public
download page, like a browser would. With a key (Settings → itch.io API key, created at
<https://itch.io/user/settings/api-keys>) the official API is used, which is more reliable and gives
access to mods you bought.

## Adding a mod to the list

Open a pull request editing [`sources.json`](sources.json):

```json
{
  "id": "my-mod",
  "name": "My Mod",
  "author": "me",
  "description": "What it changes.",
  "source": { "type": "itch", "url": "https://me.itch.io/my-mod" },
  "tags": ["map", "ui"]
}
```

Source types: `itch` (`url`), `github` (`repo`: `owner/name`, optional `assets` regex),
`url` (`url` to a `.pak`/`.zip`), `local` (`path`, only for personal lists).

Variants are optional. Without them, the user picks among the files of the release. With them:

```json
"variants": [
  { "id": "full", "name": "Full package", "file": "^FULLPACKAGE\\b", "default": true },
  { "id": "light", "name": "Light map", "file": "^Map", "pak": "Light/", "group": "map" },
  { "id": "dark",  "name": "Dark map",  "file": "^Map", "pak": "Dark/",  "group": "map" }
]
```

- `file`: case-insensitive regex on the remote file name (itch upload title or release asset name).
- `pak`: optional regex on the path of the `.pak` inside the downloaded `.zip`.
- `group`: variants in the same group are mutually exclusive (radio buttons).
- `default`: preselected on first install.

## Building

```
cargo run            # debug
cargo test           # unit tests
cargo build --release
```

Optional tests against real data:

```
FMM_TEST_PAKS="<Foxhole>/War/Content/Paks" cargo test -- --nocapture   # pak reader + full install lifecycle on a temporary copy
FMM_NET_TESTS=1 cargo test itch_live -- --nocapture                      # downloads a small mod from itch.io
```

Releases: bump `version` in `Cargo.toml`, push a tag `vX.Y.Z`; the workflow builds the Windows
installer (Inno Setup) and the Linux binary and publishes them.

## Where things are stored

| | Windows | Linux |
|---|---|---|
| Settings | `%APPDATA%\YetAnotherRandomProject\FoxholeModManager\config` | `~/.config/foxholemodmanager` |
| Installed mods, state | `%APPDATA%\YetAnotherRandomProject\FoxholeModManager\data` | `~/.local/share/foxholemodmanager` |
| Cache | `%LOCALAPPDATA%\YetAnotherRandomProject\FoxholeModManager\cache` | `~/.cache/foxholemodmanager` |
