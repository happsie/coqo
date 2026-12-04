# Spike #798: the change map

The findings and the decision are in [ADR 0052](../../adr/0052-change-map.md). The prototype is in the crates rather than here, because it renders inside Coqo:

- the engine: `crates/symbols/src/changemap.rs`, with tests in `crates/symbols/tests/changemap.rs`;
- the route: `symbols/changeMap` in `crates/coqod/src/change_map.rs`;
- the tab: `crates/coqo/src/git/change_map_tab.rs`, opened from the palette's **Change map**.

## Running it

The engine on a real commit, printing the map and its timing (release build):

```sh
COQO_MAP_REV=f80a92ce COQO_MAP_REPO=/path/to/repo \
  nice -n 19 cargo test --release -p coqo-symbols --test changemap real_commit -- --ignored --nocapture
```

The tab, rendered offscreen against a real daemon. It needs a GPU and writes `coqo-change-map-{dark,light}.png` to `$COQO_SHOT_DIR`. Without `COQO_MAP_FOLDER` it maps a small shop fixture; with it, it maps that folder's work tree against `HEAD`:

```sh
COQO_MAP_FOLDER=/path/to/repo COQO_SHOT_DIR=/tmp/shots \
  nice -n 19 cargo test -p coqo --bin coqo change_map_screenshots -- --include-ignored --nocapture
```
