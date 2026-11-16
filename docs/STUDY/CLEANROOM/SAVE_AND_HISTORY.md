# Tiny Glade: save format, undo/redo and sessions

Clean-room Analyst report (pass 11). Written for the Gouache Implementer; design only. Evidence:
history, session and save symbols; serde field names (pass 3); system signatures. No save file
contents were read. Tags as in `BUILDING_SYSTEM.md`.

---

## 1. Model `[CS]`

- A save is **an edit history plus snapshots**, not a scene dump. The scene is the result of
  replaying edits from a snapshot.
- **History** = one linear **edit chain** (indexed) of typed edits across all domains, a current
  position, the start of the history, and a set of **resolved snapshots** (full state at certain
  chain indices, stored as separate files named by snapshot id).
- A new edit after undo **drops the future** (no branching).

## 2. Edit types `[CS from serde names]`

- **Walls:** compound edits (several walls changed in one action, built as a sequence, possibly
  concurrent), new wall, height changed, merge, split/erase (with rewiring), rigid moves.
- **Roofs:** create, delete, visual edit (height, profile, tip offset, ridge, eave), ridge
  direction switch, flat-rim style change.
- **Terrain strokes:** new, edit (height, falloff), move, delete — with direct **revert/reapply**.
- **Decorators:** place, change, remove, rotate — stored as **before/after diffs** of decorator
  storage (defaults omitted to keep diffs small).
- **Stairs**, **auto-clutter** changes, **trees** (insert, move, delete; missing prefab handled).
- **Rasters:** path, cobblestone styles, water, garden, plant paint strokes (brush points, radius,
  blend mode, additive or erase, before/after hashes).
- **Colour customisation** (palette ids, lantern brightness, chimney smoke, window light, stair
  options).

## 3. Undo / redo `[CS]`

- Undo/redo moves the chain position. To reach a position the game **restarts from the closest
  resolved snapshot** at or before it and **replays** the edits in between through a replay
  command buffer, with **animations made instant** during replay. Domains whose edits carry
  inverses (terrain, decorator diffs) can apply them directly.
- Recording is deferred until an interaction finishes ("potential mutation" is finalised), so a
  drag produces one edit.
- UI history buttons and a history-replay "play select" animation exist (watching a build replay).

## 4. Sessions and files `[CS names]`

- A session folder holds `save.json` (meta), `history.json` (edit chain), a `snapshots/` folder,
  and a screenshot; backups and deleted saves have their own folders; a beta-saves folder exists.
- Session meta includes glade type/theme, time of day, weather states, camera, glade settings.
- Loading options: create new, load, **append on load**, **skip the last commands**, **ignore a
  snapshot** — i.e. crash recovery by trimming a bad tail or rebuilding from history.
- **Input recording**: player input can be recorded to `inputs.json` with the history start and
  replayed for bug reproduction; a crash reporter collects it.
- Starting builds ship as the same format (history + snapshots + screenshot).

## 5. Recommendations for Gouache `[I]`

- Use the same shape for map documents: **intent edit log + periodic snapshots**, deterministic
  replay (our generation is already deterministic by rule). Snapshots every N edits or on save.
- Typed edits per domain; diffs for heavy stores; inverses where cheap.
- Instant-animation replay mode; one edit per completed interaction.
- Crash-safe loading by tail trimming; optional input recording for repro (fits our CLI tooling:
  `gouache_cli` could replay a recorded edit log headless and hash the result).
- For an MMORPG editor, add what Tiny Glade lacks: **branch-free merge of per-tile logs** (one
  history per tile) so several designers can work on different tiles.
