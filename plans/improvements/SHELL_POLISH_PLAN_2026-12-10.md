# SHELL POLISH PLAN: 2026-12-10 (the pilot face)

**Round:** the bounded shell polish sprint (10 working days maximum, freeze on
a fixed date). Scope is every shell fix proposed in the 2026-12-10 review:
the in-app brand mark, window launch and geometry, motion, loading states,
radius and native controls, the audit showcase row, and the app icon.
**Baseline:** brain-server `29ddde4a` (1.29.53), tree clean, in sync.
**This file is the round's plan.** Sections land as steps; each step names its
acceptance check and its command. Version claims are corrected at measurement
time and recorded here, not silently.

---

## 0 · Ground, re-verified at planning time

| §0 check | Expected | Measured |
|---|---|---|
| HEAD | `29ddde4a` | `29ddde4a` (1.29.53) ✓ |
| tree | clean, in sync | clean, in sync ✓ |
| plan file | absent | absent ✓ (this file creates it) |
| base window | 1024x768, `resizable` only | `tauri.conf.json:14-22` exactly that ✓ |
| macOS window | same five fields plus overlay keys | `tauri.macos.conf.json:3-20` ✓ |
| window-state crate | absent from the lock | absent from `src-tauri/Cargo.lock` ✓ |
| brand pin | `appshell-chrome.test.ts:217` asserts `'S'` | `:217` ✓ |
| C10 pin | `ci-gates.test.ts:209-210` says no fetch step | present ✓ |
| reduced motion | transitions only | `app.css:370-374` ✓ |
| loading sites | six testids plus governance | present ✓ |
| accent pins | `theme-retune.test.ts:211-239` | present ✓ |
| icon master | 1024 PNG, 825 tile at 100px inset | `shell/app-icon.png` ✓ |
| shell scripts | no root gate script | `dev`, `build`, `preview`, `gen:api`, `test`, `test:watch`, `test:e2e`, `lint`, `check`, `tauri` ✓ |

Measured versions that the plan pins: tauri `2.13.0` (`Cargo.toml:34`),
tauri-plugin-updater `2.14` (`:35`), window-state `2.5.1` (crates.io 2.x
release; `3.0.0-alpha.2` is not adopted). No correction to the plan's claims
was needed at this table.

---

## 1 · Laws for the round

1. No new UI dependency. No `bits-ui`, no `mode-watcher`, no webfont.
   The only new crate is `tauri-plugin-window-state = "2.5.1"`.
2. Native controls are not re-chromed. `platform.ts:1-10` stays true.
3. Proof states stay green. Action may become blue; verified is never blue.
4. No invented facts in the UI: no head hash, no record count, no anchor
   proof that the endpoint does not return.
5. Every loading testid survives. Existing tests may not be weakened.
6. Every new user-visible string lands in all five catalogs. The parity test
   (`tests/i18n-parity.test.ts`) is the enforcement.
7. The ten days are a cap, not a target. If the three-stranger watched
   install says "fine", cut the scope and freeze early.

Out of scope for this round: the Rune rewrite, the docs/blog migration,
pricing, any traffic or star claim, and any change under `modules/`.

---

## 2 · A: remove the in-app brand mark

The app needs no logo inside itself. The rail tile is a placeholder `S`, and
the site mark is an M. Shipping the `S` on the first screen is worse than
shipping no mark.

### A1. The rail

File: `shell/src/lib/components/AppShell.svelte`.

- Line 531: drop `pt-14`; add `relative` and
  `pt-[calc(var(--titlebar-inset)+0.75rem)]`.
  The result is 56px on macOS (unchanged clearance for the traffic lights)
  and 12px on Windows/Linux (the dead 56px disappears).
- Replace lines 537-549 (the drag strip and the brand span) with a single
  absolutely positioned strip at the rail's top:

```svelte
<!-- The traffic lights sit over this rail at the window's top-left.
     The padding below clears them; this strip is drag only. No brand
     mark lives in the app (operator call, 2026-12-10). -->
<div
    class="absolute inset-x-0 top-0"
    style="height: var(--titlebar-inset)"
    data-tauri-drag-region
    aria-hidden="true"
></div>
```

- Keep the new-chat block (551-562) where it is; with the new padding it
  starts at 56px on macOS and 12px elsewhere.
- Do not move `data-tauri-drag-region` off the strip. The main column's own
  strip (`:836-840`) is unchanged.

### A2. The comment debt

- `AppShell.svelte:534-536`: rewrite to the comment above.
- `app.css:596-604`: drop "the brand text" from the drag-region explanation.
  Keep "the kernel version, or a dialog title". Keep the pointer-events rule
  at 605-607; `dialog.svelte:88-94` still needs it.

### A3. Tests and keys

- `tests/appshell-chrome.test.ts:212-216`: rewrite the comment to say the
  rail carries no brand mark and the accessible name lives on the aside.
- Line 217: replace
  `expect(screen.getByTestId('shell-brand').textContent).toBe('S');`
  with
  `expect(screen.queryByTestId('shell-brand')).toBeNull();`
- Keep the facts-dot pins (208-210), the palette absence pin (218-221), and
  the Settings name count (222-225).
- Keep `shell.brand` in all five catalogs and keep
  `activeLabel` (`AppShell.svelte:101-104`). It is still the fallback for an
  unknown entry and the locale-capability tests pin it. Deleting the key is a
  separate i18n change, not part of this round.

### A4. Acceptance

- `pnpm test -- tests/appshell-chrome.test.ts` passes.
- No `shell-brand` node in the DOM; no `S` tile on screen.
- On macOS the window still drags from the rail's top and from the main
  column's top strip.
- On Windows/Linux the rail's first control sits 12px from the top.
- Traffic lights are not covered by an opaque element.

---

## 3 · B: window launch and geometry

The window currently opens at a fixed 1024x768, has no minimum, does not
center, and has no saved state. On macOS `transparent: true` plus an early
webview paint is the flash risk.

### B1. Config fields

Edit both `shell/src-tauri/tauri.conf.json:14-22` and
`shell/src-tauri/tauri.macos.conf.json:3-20`. The macOS file replaces the
base window array, so every field must be duplicated there.

```json
{
  "title": "StewardMem",
  "label": "main",
  "width": 1280,
  "height": 800,
  "minWidth": 960,
  "minHeight": 640,
  "center": true,
  "visible": false,
  "resizable": true
}
```

Keep the macOS-only keys (`titleBarStyle`, `hiddenTitle`, `transparent`,
`windowEffects`) exactly as they are. Do not add `backgroundColor` on macOS
(the window is transparent, and an opaque color would break the glass
effect). Do not add it on the other platforms in this round; the hidden
window plus show-on-ready already prevents a white first frame.

Do not set `trafficLightPosition` yet. The rail is 60px wide and the native
lights are drawn above the webview. Measure the collision after A lands; only
if a light is unclickable does the window config gain a position inset.

### B2. Reveal from Rust

File: `shell/src-tauri/src/lib.rs`.

Add the import (the module path is `tauri::webview::PageLoadEvent`, re-exported
at `webview/mod.rs:22`):

```rust
use tauri::webview::PageLoadEvent;
```

Add the hook to the builder chain, after the last `.manage(...)` and before
`.setup(...)`:

```rust
.on_page_load(|webview, payload| {
    if payload.event() != PageLoadEvent::Finished {
        return;
    }
    let Some(window) = webview.window() else { return; };
    match window.is_visible() {
        Ok(true) => {}
        _ => {
            if let Err(err) = window.show() {
                eprintln!("shell: show after page load failed: {err}");
                return;
            }
            if let Err(err) = window.set_focus() {
                eprintln!("shell: focus after page load failed: {err}");
            }
        }
    }
})
```

Notes:

- `Manager` is already imported at `lib.rs:117`; `Webview::window()` needs no
  new trait.
- The global `on_page_load` fires for config-declared windows created before
  `.setup()`. The plugin's own handlers run after this hook.
- The app reveals itself only on `Finished`, so no half-painted frame is
  shown.
- The plugin never shows the window because `StateFlags::VISIBLE` is excluded
  (B4), so this hook is the only reveal path in release.
- Add a debug-only safety net at the end of `setup`, so a dev server that
  never finishes loading does not leave an invisible window:

```rust
#[cfg(debug_assertions)]
if let Some(window) = app.get_webview_window("main") {
    if !window.is_visible().unwrap_or(false) {
        let _ = window.show();
    }
}
```

The `let _ =` here is a UI call, not a store write; the repo's write rule does
not apply. If a lint objects, log the error instead.

### B3. Config and reveal pins

New file: `shell/tests/window-launch.test.ts`. It reads the two JSON configs
and `src/lib.rs` as text and pins:

- base window: `width 1280`, `height 800`, `minWidth 960`, `minHeight 640`,
  `center true`, `visible false`, `resizable true`.
- macOS window: every one of those fields has the same value (loop over the
  seven names), and the four overlay keys are still present.
- `lib.rs` contains `PageLoadEvent::Finished`, `webview.window()`,
  `window.show()`, and does not contain `visible: true`.
- `capabilities/main.json` does not grant `core:window:allow-show` (the reveal
  is Rust-side; adding the permission would widen the webview surface for no
  reason).

### B4. Window state

`shell/src-tauri/Cargo.toml`: add after line 35:

```toml
tauri-plugin-window-state = "2.5.1"
```

`shell/src-tauri/Cargo.lock`: run `cargo update -p tauri-plugin-window-state`
or a locked fetch/build, then commit the new lock lines. The lock is tracked;
a missing lock line is a red CI lane.

`lib.rs`, in the builder chain (before `.setup(...)`, order against the
updater does not matter):

```rust
use tauri_plugin_window_state::{Builder as WindowStateBuilder, StateFlags};

.plugin(
    WindowStateBuilder::default()
        .with_state_flags(StateFlags::all() & !StateFlags::VISIBLE)
        .build(),
)
```

- `StateFlags::all()` covers size, position, maximized, decorations, and
  fullscreen. Removing `VISIBLE` means the plugin records visibility but
  never calls `show()` itself, so the reveal stays in B2 and there is no
  double show.
- Do not call `.with_filename(...)`; the default `.window-state.json` in the
  app config dir is correct and keeps the file out of the repo.
- Do not add the plugin's JS guest bindings or permissions. We never invoke
  it from the webview.
- The plugin restores a saved position only when a saved monitor intersects;
  an unplugged external display falls back to centered. That is the desired
  behavior and needs no custom code.

### B5. CI fetch step

`.github/workflows/shell.yml`: after the root fetch (161-163), add:

```yaml
- name: Fetch the shell registry (populates it for the offline Tauri test)
  working-directory: .
  run: cargo fetch --locked --manifest-path shell/src-tauri/Cargo.toml
```

`tests/ci-gates.test.ts:209-210`: replace the C10 comment with the new
contract (the shell fetch populates the registry; clippy stays online; the
test stays `--locked --offline`). Add a pin for the new workflow line and
keep the clippy/test pins at 211-216 unchanged.

### B6. Acceptance

- `cargo fmt --manifest-path src-tauri/Cargo.toml -- --check` passes.
- `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings`
  passes.
- `cargo test --manifest-path src-tauri/Cargo.toml --locked --offline` passes
  after the fetch step.
- `pnpm test -- tests/window-launch.test.ts tests/ci-gates.test.ts` passes.
- Manual, cold profile: first launch opens centered at 1280x800, no white
  flash, no invisible window. Move and resize, quit, relaunch: geometry is
  restored. Maximize, quit, relaunch: maximized. With a second display
  attached, move there, quit, relaunch: restored on that display.
- First run on a clean machine (no `.window-state.json`): centered default,
  visible after load. This is the exact case the plugin does not show.

---

## 4 · C: motion

The shell animates almost nothing. The goal is a quiet enter, not choreography.

### C1. Route enter

File: `AppShell.svelte:848-849`. Wrap the content container in a keyed block:

```svelte
{#key page.url.pathname}
    <div class="page-enter mx-auto flex min-h-full w-full max-w-3xl flex-col px-6 pt-2 pb-6">
        {@render children()}
    </div>
{/key}
```

`page` is already derived from `$app/state` (`AppShell.svelte:30`).

`app.css`: add

```css
@keyframes shell-enter {
    from { opacity: 0; }
    to { opacity: 1; }
}
.page-enter {
    animation: shell-enter 160ms ease-out;
}
```

Opacity only. No transform: a transformed ancestor becomes the containing
block for fixed-position dialogs and the command palette.

### C2. List stagger

Only the decisions list and the audit event list. Cap the index at 8 so a
long list does not stagger for seconds:

```svelte
style="--row: {Math.min(i, 8)}"
class="row-enter"
```

```css
.row-enter {
    animation: shell-enter 140ms ease-out both;
    animation-delay: calc(var(--row) * 18ms);
}
```

### C3. Audit verdict reveal

On the `audit-chain` badge only, add `class:verdict-enter={...}` keyed to the
chain state change. Same opacity keyframe, 120ms. Do not animate the count or
the domain chips; those are facts, not a verdict.

### C4. Reduced motion

`app.css:370-374` currently disables transitions only. Extend it:

```css
@media (prefers-reduced-motion: reduce) {
    *,
    *::before,
    *::after {
        transition: none !important;
        animation: none !important;
    }
}
```

That also disables `animate-fade-in` (dialog and palette backdrops) and the
new classes. The skeleton pulse is separately guarded in D.

### C5. Acceptance

- `pnpm check` passes; no `transition:` or `animation:` added outside
  `app.css`.
- Navigating between routes fades the content in once; the nav and rail do
  not move.
- With "Reduce motion" on in macOS System Settings, no fade, no stagger, no
  pulse.
- Dialogs still position against the viewport (the no-transform rule).

---

## 5 · D: loading skeletons

Six surfaces show a bare testid paragraph plus copy. Governance has three
bare `aria-busy` paragraphs with no testid. The recall trace shows `…`.

### D1. The primitive

New files:

`shell/src/lib/components/ui/skeleton/skeleton.svelte`

```svelte
<script lang="ts">
    import { cn } from '#lib/utils.js';
    let { class: className = '', ...rest } = $props();
</script>

<div
    data-slot="skeleton"
    class={cn('animate-pulse rounded-md bg-muted motion-reduce:animate-none', className)}
    {...rest}
></div>
```

`shell/src/lib/components/ui/skeleton/index.ts` re-exports it, matching the
`progress` and `card` pattern.

### D2. Replace the text-only states

Keep every existing testid and `aria-busy`. Move the copy into an sr-only
live region so a screen reader announces the state once:

```svelte
<div data-testid="audit-loading" aria-busy="true">
    <span class="sr-only" role="status">{m['audit.loading']()}</span>
    <div class="space-y-3" aria-hidden="true">
        <Skeleton class="h-4 w-1/3" />
        <Skeleton class="h-4 w-2/3" />
        <Skeleton class="h-4 w-1/2" />
    </div>
</div>
```

Sites:

| File | Line | Testid |
|---|---|---|
| `routes/audit/+page.svelte` | 236-237 | `audit-loading` |
| `routes/decisions/+page.svelte` | 179 | `decision-list-loading` |
| `routes/decisions/[id]/+page.svelte` | 464, 694 | detail and replay |
| `routes/journey/+page.svelte` | 195 | `journey-loading` |
| `routes/review/+page.svelte` | 315 | existing |
| `routes/governance/+page.svelte` | 77, 114, 169 | none: add `governance-loading` to each |
| `routes/recall/[trace_id]/trace/+page.svelte` | 108 | none: add `trace-loading`, replace `…` |

Row shapes should match the real row height on each surface so the swap does
not jump. Three skeleton rows are enough; do not simulate the full list.

### D3. Copy keys

Reuse the existing keys (`audit.loading`, `decisions.list.loading`,
`decisions.detail.loading`, `decisions.replay.loading`, `journey.loading`,
`review.loading`, `governance.loading`). Add one key, `common.loading`, to
all five catalogs for the trace surface and any future generic use. The
parity test requires the same key set in en/de/fr/es/nl; a missing key is a
red test, not a fallback.

### D4. Gzip record

`tests/chat-spine.test.ts` records a running gzip total. After the build,
measure the new total and update the recorded number in the same commit. Do
not hand-type an estimate.

### D5. Acceptance

- Every testid above is still in the DOM while loading.
- `pnpm test` passes, including `decision-view.test.ts:170` (the testid pin)
  and the i18n parity test.
- Loading to loaded does not shift the first row by more than one row height.
- Settings keeps its button spinners; they are action feedback, not page
  loading.
- With reduce motion on, skeletons are static blocks and the sr-only copy
  still announces.

---

## 6 · E: radius and native controls

This section is deliberately small. Most of the "inconsistency" is the
platform contract working.

### E1. Radius

Leave the platform blocks authoritative:

- base `--radius: 8px`, `--radius-lg: 12px` (`app.css:128-129`);
- macOS `7px` / `10px` / `32px` control (`:178-180`);
- Windows `4px` / `8px` / `36px` (`:246-248`);
- Linux `12px` / `16px` / `40px` (`:255-257`).

Do not add a global radius override. The only radius removal this round is
the rail tile in A. Existing cards, dialogs, and the palette already use
`rounded-xl` with `ring-1 ring-foreground/10`; no new shadow token is
justified, and no new overlay shadow is added.

### E2. Native selects

Leave the four native selects as they are:
`settings/locale-section.svelte:20`, `settings/import-section.svelte:190`,
`recall/+page.svelte:390`, `decisions/[id]/+page.svelte:668`.

`platform.ts:1-10` is the recorded law: tokens adapt, controls are not
re-chromed. Record the exception in the round's evidence, not in code. If a
chevron is ever required, it is an inline SVG wrapper, never `bits-ui`.

### E3. Acceptance

- `pnpm test -- tests/theme-retune.test.ts` passes unchanged.
- `grep` finds no new hardcoded radius on a surface outside
  `components/ui/`.
- The four selects render with the OS control on macOS and Windows.

---

## 7 · F: the audit showcase row

The audit page has the material for a defensible proof row and currently
shows only a badge and a count. Compose, do not invent.

### F1. The row

Above `audit-chain` (`routes/audit/+page.svelte:166`), add one row that reads
only from data already loaded:

- verdict: `ChainRead.ok.verified` drives the existing `data-chain` badge;
  keep the verified styling on `--ok` (green), not `--brand`, if the accent
  moves in §9.
- coverage count: `audit-count` (`:178-180`) stays the source.
- domains: chips from `ChainRead.domains` (`src/lib/api/audit.ts:38-42`).
  A `false` domain reads "not verified", never "broken". A chip is
  `data-testid="audit-domain"`, with a stable `data-domain` name.
- latest event time: the newest loaded event's timestamp, formatted with the
  existing date helper. If no event is loaded, omit the time; do not print a
  placeholder.

If `ChainRead` is `offline`, `refused`, or `malformed`, show the existing
refused text (`audit.chain.refused`, `en.json:363`) and no chips. No head
hash, no total record count, no anchor claim: `GET /ump/audit/verify` returns
only `verified` and `domains`.

### F2. Copy

New keys (all five catalogs): `audit.showcase.domains`,
`audit.showcase.domain_verified`, `audit.showcase.domain_unverified`,
`audit.showcase.latest`. Reuse `audit.chain.verified` / `broken` /
`unverified` for the verdict.

### F3. Tests

Add to the audit page test: a stub with
`domains: { memories: true, keys: false }` renders two chips, the second
reading "not verified"; no string "broken" appears; the verdict badge still
carries `data-chain`. A refused read renders the refused text and zero chips.

### F4. Acceptance

- `pnpm test -- tests/audit*.test.ts` passes (name the actual file at
  execution).
- The row fits at 960px width without wrapping the badge.
- No new network call, no new endpoint, no claim not returned by the API.

---

## 8 · G: the app icon

The geometry is already correct: `shell/app-icon.png` is 1024x1024 with a
825x825 opaque tile at a 100px inset (80.57%), radius about 185, which is
Apple's grid. Only the glyph and the navy are open.

### G1. The decisions

- Navy: recommend site navy `#0f1623`, the brand lockup ground, so the Dock
  icon matches the site mark. The alternative is the shell navy `#1d2b3a`,
  which matches the app's own surfaces. Pick one; do not average.
- Glyph: replace the placeholder `S` with the M from
  `stewardmem-site/src/lib/components/Seal.svelte`
  (`viewBox 0 0 32 32`, `M8.5 22V9.5L16 16.5l7.5-7V22`, stroke 2.6,
  underline `M12 25.5h8` in `#30D158`). At icon scale the stroke must be
  heavier: about 4.8 units on the 32-unit grid, so a 16px render keeps
  about 2px. Keep the green underline; it is the one non-neutral brand cue.

### G2. The master and the generator

- Add a vector master `shell/app-icon.svg` at 1024x1024:
  `rect x=100 y=100 width=825 height=825 rx=185 fill=<navy>`, the M path
  scaled and translated into the tile, stroke white, green underline.
- Run `pnpm tauri icon shell/app-icon.svg -o src-tauri/icons` from `shell/`.
  The generator accepts squared PNG or SVG and writes the full set
  (`icon.icns`, `icon.ico`, PNGs, Store logos, android/ios).
- Keep `shell/app-icon.png` as the raster reference, or replace it with a
  1024 export of the SVG. If it stays, it must match the SVG.
- Add `icons/icon.ico` to `bundle.icon` in `tauri.conf.json:41`. The macOS
  file's bundle block does not touch the icon list, so one edit is enough.

### G3. Acceptance

- `git status` shows the master plus the full regenerated set; no icon file
  is left stale.
- Visual check at 16, 32, 128, and 512 px: the M is legible, the underline
  does not merge into the tile edge, the tile radius matches the other Dock
  icons.
- macOS: the app in `/Applications` and in the Dock shows the new icon after
  a relaunch (Dock caches; `killall Dock` if needed).
- Windows: `icon.ico` is in the bundle list and the installer shows the mark.

---

## 9 · Policy decisions (recorded, not implied)

### P1. Font: system stack stays

No self-hosted Inter. The CSP is `font-src 'self'`, so hosting is possible,
but it adds four or five weight files, a license file, and a render delay for
no pilot-visible gain. `app.css:148` and the platform stacks at 245/254 stay.

### P2. Accent: keep teal unless the operator overrules

The teal is a recorded decision (commit `7863b87e`, D1), not an oversight.
`app.css:112-119` permits an operator overrule to an own blue on `--accent`
and `--focus` only.

If approved, the exact values are:

- light: `--accent: #0a6fd6`, `--focus: #0a6fd6`,
  `--ring: rgba(10, 111, 214, 0.35)`;
- dark: `--accent: #4ca2ff`, `--focus: #4ca2ff`,
  `--ring: rgba(76, 162, 255, 0.35)`;
- keep dark `--primary-foreground: #0d1a17` (6.73:1 on `#4ca2ff`; white
  fails);
- remove the Windows overrides at `app.css:249-250` and `294-295` so one
  accent wins on every platform;
- rewrite the D1 comment at 112-119;
- move the audit verified badge from `--brand` to `--ok` so proof stays
  green.

`#0a6fd6` passes every `theme-retune` pin (4.60 on `--bg`, 4.93 on
`--surface`, 4.93 with white ink). `#0a84ff` does not (3.40 as text) and is
not a candidate.

### P3. Native select: leave it

See E2. The recommendation is no wrapper this round. If the operator wants
one, it is a separate component with its own keyboard and screen-reader
tests, not a styling patch.

### P4. Window default: 1280x800

The current 1024x768 is the "fixed awkward size" the operator named. 1280x800
fits a 13-inch MacBook Air (1440x900 scaled) with room for the rail and the
content column. The minimum 960x640 keeps the audit row and the decisions
list usable.

---

## 10 · Sequencing and the freeze

| Day | Step | Output |
|---|---|---|
| 1 | A | brand removed, padding corrected, test pin flipped |
| 2 | B1-B3 | config, Rust reveal, launch pins |
| 3 | B4-B5 | window-state plugin, lockfile, CI fetch, C10 update |
| 4 | C | route enter, two staggers, reduced-motion guard |
| 5-6 | D | skeleton primitive, seven surfaces, copy keys, gzip record |
| 7 | E + G | radius/no-op record, icon master and regeneration |
| 8 | F | audit showcase row and its test |
| 9 | gates | full test, check, lint, fmt, clippy, cold install |
| 10 | freeze | tag the round, run the three watched installs |

Run the three-stranger watched install on the current build before day 1.
If they say "fine" and nothing is broken, cut days 4-8 to taste and freeze
on the spot. "Does not look broken" is the pilot bar, not "finished".

Gates before the freeze (from `shell/` unless noted):

```sh
pnpm test
pnpm check
pnpm lint
cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --locked
```

From the repo root, once:

```sh
cargo fetch --locked --manifest-path shell/src-tauri/Cargo.toml
scripts/repo-brief.sh
```

If a test count badge exists for the shell lane, run `scripts/badges.sh
--verify-count` before the tag; never hand-type a count.

---

## 11 · Rollback

- A: revert the `AppShell.svelte` hunk and the test pin. The catalogs do not
  change, so i18n parity is unaffected.
- B: remove the plugin line, its builder block, and the lockfile hunk; delete
  `on_page_load` and the debug show; set `visible` back to `true` (or remove
  the key). The config pin test moves with it.
- C: remove the keyed block and the two classes; the reduced-motion guard can
  stay (it is stricter, not looser).
- D: one surface at a time; the component and `common.loading` can stay if
  only one replacement regresses.
- G: `git checkout -- src-tauri/icons shell/app-icon.png` and regenerate from
  the previous master. The old master is in history.

No step rewrites history. `main` is the only branch; no force-push.

---

## 12 · Open operator decisions

1. Freeze date. Recommendation: 2026-12-20, ten working days from this plan.
2. App icon navy: `#0f1623` (recommend) or `#1d2b3a`.
3. App icon glyph: M (recommend) or keep the S.
4. Accent: keep teal (default) or adopt the `#0a6fd6` / `#4ca2ff` pair.
5. Native selects: leave them (recommend) or schedule a Select component
   after the pilot.
6. `icons/icon.ico` joins `bundle.icon`: yes (recommend) or leave the list.
7. The three watched installs: names and dates. Without them the "does not
   look broken" bar is unmeasured.

Still outside this plan and still open: the four shell screenshots (unreadable
or missing), the runway number, the vertical, and the pilot offer. Those
block outreach, not the shell.
