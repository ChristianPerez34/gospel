# Gospel desktop startup: React or Svelte?

**Kept React.** On an 80-task desktop comparison the Svelte list reached the
DOM 5.5 ms sooner, but the two lists were ready within 1 ms of each other.
The [implementation follow-up](#implementation-follow-up) measures two changes
to Gospel: opening the window while the login shell runs, and running type
checking and bundling together. On this Mac the populated overview opened
**151 ms sooner** with the local zsh profile and the checked frontend build took
**1.93 s less**. The launch gain depends on the shell profile.

Original research baseline: `dev` at `b0ffaec48bc7a3d19cde743aecca794936766273`.
The three experiments below used disposable copies before the implementation.
The framework comparison covers a working slice. Full Svelte startup,
streaming performance and build time remain unknown.

## Desktop results

Medians in ms, eight complete alternating pairs per comparison after warm-up.
Compare within each pair of rows. The last two pages implement only the list.
“Ready” means a loaded overview with an enabled primary button and two frame
callbacks. The actions below succeeded in every included run.

| Page | Process to ready | Navigation to loaded DOM | Navigation to ready | First action to ready |
| --- | ---: | ---: | ---: | ---: |
| Gospel, empty | 538 | 187.5 | 206.5 | 33 (new task) |
| Defer chat, empty | 508 | 137 | 146 | 34 (new task) |
| Gospel, 80 tasks | 590 | 191.5 | 213.5 | 35 (open chat) |
| Defer chat, 80 tasks | 527 | 141 | 162.5 | 87.5 (open chat) |
| React list, 80 tasks | 451.9 | 87 | 116 | Selection checked |
| Svelte list, 80 tasks | 451.1 | 81.5 | 119 | Selection checked |

- **Svelte: mixed.** Reached the loaded DOM earlier in all eight pairs; quicker end-to-end
  in four. React launches ranged from 434–454 ms, Svelte 437–454 ms. Filter
  updates averaged 1.13 vs 0.90 ms per click to DOM change (median across
  launches). This sub-millisecond difference is exploratory. Neither a paint
  improvement nor a material launch win was demonstrated.
- **Deferring chat: reject as tested.** With 80 tasks, the 63 ms (10.7%)
  improvement came with a 52.5 ms penalty on first chat, over the 16.7 ms
  allowance. Process to first conversation was 623 vs 616 ms. A future test
  could preload on intent, checking keyboard and immediate clicks too.
- **Before navigation:** on the populated stock page, the median estimated
  pre-navigation interval was 387 ms (wall duration less navigation duration
  per sample). This includes process creation, native setup and WebView startup.
  The isolated login shell took 17 ms and store/trace setup about 2 ms.
  The balance is unattributed. Phase medians need not sum to totals.

## Criteria set before measurement

There is no `docs/design-principles.md` or `docs/project-goals.md` in this tree.
I used these provisional thresholds for the comparison:

- Recommend a migration for speed only with at least **100 ms and 20%** lower
  median process start to usable overview on equivalent desktop builds, with no
  lost functionality or more than 1 frame (16.7 ms) added to opening a task.
  Use two animation callbacks after the loaded overview appears as a rendering
  opportunity, check the action works, and distinguish that proxy from actual
  pixels on screen. Time navigation and DOM updates separately.
- Count a build win at **15%** lower median checked production frontend build
  time. Separate type checking, bundling and native compilation. A smaller file
  or a partial port alone cannot establish either full-app claim.
- Keep the backend, workspace scoping, transcript ownership
  ([ADR-0004](../adr/0004-persisted-sessions-in-app-global-storage.md),
  [ADR-0019](../adr/0019-one-owner-for-session-histories.md)),
  streaming order ([plan 026](../../plans/026-coalesce-streamed-text-updates.md))
  and shell tool discovery intact. Never use a real Gospel database or credentials.

## Investigation log

Inputs: one workspace, empty and 80-task cases (the first page in
`src/components/CommandCenter.tsx:49`); same machine, Vite target and native
runtime. Repeated launches use new processes with warm OS caches. This does
not measure boot after a restart, Finder launch, multiple workspaces, provider
network requests, a signed bundle or other platforms.

### 1. Production frontend build — complete

Apple M2, arm64 macOS 26.3, Bun 1.3.14, Node 26.8.2, TypeScript 5.6.3,
Vite 6.4.2 (`safari13`, minified), React/DOM 18.3.1. On the archived revision
with the checkout's dependencies, run `bun run tsc` then
`bun run vite build --manifest --outDir <fresh-output>` as separate processes
(the two stages in `package.json:11`). Compare stock with just `ChatView`
loaded via [React.lazy](https://react.dev/reference/react/lazy) and a local
Suspense boundary in `src/components/AppShell.tsx:25,1263`. Alternate order,
discard the first pair, then take three pairs. Sum raw JS reachable from
`index.html` via static `imports` in the [Vite manifest](https://v6.vite.dev/guide/backend-integration.html).

| React variant | Initial JS | Total JS | Type check | Bundle | Paired total median |
| --- | ---: | ---: | ---: | ---: | ---: |
| Current | 1,305,866 B | 10,668,700 B | 2.754 s | 2.396 s | 5.155 s |
| Defer chat | 622,882 B | 10,667,556 B | 2.709 s | 2.446 s | 5.148 s |

The overview starts open. Deferring chat moves Streamdown and its code path
(`src/components/ChatView.tsx:1–3`, `src/lib/markdown.ts:1–17`) off the initial
import graph. This cuts initial JS by 52.3% with identical CSS byte count
(151,481 B) but misses the build threshold. At this checkpoint two experiments
remained: time startup and check the first conversation.

### 2. Matched task lists and real launches — interrupted, completed in 3

**Framework comparison.** Two isolated Vite entry points implement the same
keyed list from `src/components/CommandCenter.tsx:255–307`, scoped to title,
model, workspace, status, age, filter and selection. Both use the same
TypeScript loader and `src/sessionActivity.ts` functions for activity, order,
labels and time. They request workspaces and active workspace, live and archived
sessions, then policies and stats via the same seven real Tauri calls. Compare
React `createRoot`/`useState` with Svelte 5.63.0 [mount](https://svelte.dev/docs/svelte/imperative-component-api),
`$state` and [keyed each](https://svelte.dev/docs/svelte/each#Keyed-each-blocks).
Both use Vite 6.4.2 with their own plugin (React 4.7.0,
[Svelte 5.1.1](https://github.com/sveltejs/vite-plugin-svelte/blob/@sveltejs/vite-plugin-svelte@5.1.1/README.md)).
No icons, task rail, provider setup, settings, chat, streaming or test suite
in either slice. Serve the same prebuilt app CSS to both at runtime.

Five alternating pairs after a warm-up pair; `bun run tsc` or
`bun run svelte-check --tsconfig ./tsconfig.json` (4.8.2), then the same Vite
command as above. All checks succeeded. Medians:

| List | Initial JS | Type check | Bundle | Paired total |
| --- | ---: | ---: | ---: | ---: |
| React | 147,516 B | 449 ms | 339 ms | 784 ms |
| Svelte | 45,127 B | 904 ms | 448 ms | 1,366 ms |

Svelte cut JS by 69.4%. Its checked build took 74% longer on this small input.
Tool startup and checker differences matter at this scale. This result cannot
predict build times for a full port.

**Desktop baseline.** Used Rust 1.99.1, Tauri 2.12.6 / Wry 0.57.2, the native
800×600 WebView, real IPC, isolated `HOME`, `ZDOTDIR`, `XDG_CONFIG_HOME`,
`GOSPEL_DATA_DIR` and `--dir`, no provider credentials. Embedded all four
production pages in one instrumented release executable, selecting the
window URL per launch. `bun run tauri build --no-bundle` with prebuilt assets
and cached dependencies took 83.4 s once (81 s Cargo including an app recompile).
This single build includes the timing probes and all four pages. No estimate
of clean native compilation, packaging or distribution time follows from it.

To replay, use `git archive` of the revision in a temporary folder and its
locked dependencies. In that copy only, collect the four outputs' hashed
assets and named HTML files in `dist`, set `beforeBuildCommand` to empty and
use a separate application identifier. Select the local HTML page with
`context.config_mut().app.windows[0].url` before `.run(context)`. Record
elapsed time at `src-tauri/src/lib.rs:4187,4192,4254` and return page timings
via a temporary Tauri command that exits the process. Keep the production CSP.
Initialize the two SQLite files with one normal launch. For the populated
case insert 80 `active` sessions with unique IDs bound to the test workspace,
`openai` / `gpt-4o`, timestamps a second apart and one synthetic prompt/reply
per session. Give every tenth title the word “Review” for filtering.

The parent records wall time immediately before spawning. The page uses
`performance.now()` from navigation, a mutation observer for `.command-empty`
or 80 real task buttons, then two `requestAnimationFrame`
callbacks and a wall timestamp. Check the primary button is visible and
enabled; click New task or the first session. Wait for `.new-task-form` or
composer, user message and expected reply, then the same two callbacks.
Exclude setup and a warm-up pair per case; alternate order for eight pairs.

The empty case completed (stock vs split 538 vs 508 ms). On populated launch
pair five the stock window built all 80 rows in 213 ms from navigation but did
not deliver both frame callbacks within 5 s. The cause is unknown. Keep the
four complete pairs; exclude the unmatched pair from timing but count this
timeout separately. The last experiment was reserved for completing the pairs
and isolating costs outside the UI.

### 3. Recovery and controls — complete

Repeated the incomplete pair on fresh disposable data after warming both pages,
continued in the original order, then ran the two list pages. No further failures.
Checked 80 distinct titles, selection and 30 filter clicks per list launch,
alternating 80 and 8 rows. Timed clicks to DOM change, averaged per launch and
then took the median. The timeout remains a limitation on tail latency.

**Login shell: plausible contributor, exact savings uncertain.** Gospel calls
`shell_environment::initialize()` synchronously before either store and the
window (`src-tauri/src/lib.rs:4187–4268`). Time `/bin/zsh +m -ilc` with the
PATH marker command from `src-tauri/src/shell_environment.rs:7–40`, working
directory `$HOME`, normal and empty `ZDOTDIR`, eight alternating pairs after
warm-up. Check the marker and exit, discard output. In the terminal environment
the medians were 1,102 vs 9.5 ms.

Verified separately in the stock desktop page, four alternating pairs after
warm-up with 80 tasks. A wrapper restored the normal home for the login
subprocess alone, varying `ZDOTDIR`. The app kept its reduced environment,
isolated config, home and databases. Median PATH recovery was **221 vs 106 ms**;
launch **772 vs 632 ms** (18.2%). This misses the 20% threshold. The normal
profile was slower to launch in all four pairs, but one included a 617 ms
navigation. The standalone second of delay did not reproduce inside this app
test. Changing profiles can change which tools are found. An empty profile
is a diagnostic control only.

**Checked frontend build: supported.** Same stock sources, three alternating
pairs after warm-up, fresh output directories. Run the two commands in §1
serially and then as independent child processes, measuring wall time until
both finish. `tsconfig.json:14` disables TS emit. Both exited successfully
each time and all 311 output files matched the initial stock build byte for
byte, including the manifest.

| Run | Serial (s) | Concurrent (s) |
| --- | ---: | ---: |
| 1 | 5.513 | 3.199 |
| 2 | 5.583 | 3.240 |
| 3 | 5.343 | 3.369 |
| Median | 5.513 | 3.240 |

## Decision after the original experiments

No migration for speed on this evidence. The tree contains 35 non-test TSX
files outside `src/dev`, 16 non-test hook files, and 32 files importing React
Testing Library. A port would also need answers for Base UI, Lucide React and
Streamdown (`package.json:34–49`). Reopen the decision on a feature-equivalent
desktop measurement or a separate product reason to switch.

1. For launch, add temporary timing around native window creation and navigation
   on the affected packaged build. If PATH recovery is consistently costly,
   test overlapping it with startup while passing the recovered PATH to child
   processes before tool use. Preserve the shell discovery test in
   `src-tauri/src/shell_environment.rs:85–126`; avoid mutating process-wide
   PATH after starting threads. Check MCP, ACP and command execution.
2. For builds, the smallest supported change is concurrent type checking and
   bundling. Require both to pass before publishing output or allowing Tauri
   to package it (`src-tauri/tauri.conf.json:5–10`). Test failure handling
   and peak memory before adoption. No packaging speedup was measured.

## Implementation follow-up

Compare the actual `bun run build` scripts in the same archived tree, three
alternating pairs after warm-up. Require ≥15% faster
median build, identical files and failure propagation for both stages. Sample
process-tree RSS to check the memory tradeoff.

For startup, compare the same 80-task fixture on two instrumented release
binaries with identical stock assets. Measure normal zsh, empty profile and a
controlled slow profile (500 ms of login work). Require that the window no
longer waits for the shell, the slow-profile median improves by ≥100 ms and
≥20%, first chat stays within the 16.7 ms allowance, and command discovery
still passes. Record the local profile results separately. Budget: up to three
attempts per change.

### Checked frontend build

1. `bun run --parallel typecheck build:vite` reduced build time from 5.085 s
   to 3.117 s. Both failures blocked Tauri, but Vite could still write
   unchecked output to `dist`. Replaced this version.
2. **Adopted** [scripts/build.mjs](../../scripts/build.mjs). Run TypeScript
   and Vite concurrently, stage Vite's output, and replace `dist` only after
   both succeed. A build with extra CLI arguments keeps the original serial
   behavior so Vite can handle custom destinations and watch mode.

| `bun run build` | Pair 1 | Pair 2 | Pair 3 | Median | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Serial | 5.227 s | 5.147 s | 5.167 s | 5.167 s | 843 MiB |
| Concurrent, staged | 3.238 s | 3.269 s | 3.166 s | 3.238 s | 1,405 MiB |

**37.3% faster** with identical bytes in all 310 files each run (no extra
manifest). Summed process-tree RSS, sampled about every 100 ms, is the median
of per-run peaks and can count shared pages more than once. The higher memory
use may limit the benefit on smaller machines. These times exclude Cargo
and packaging.

Failure check in a disposable snapshot: save a successful `dist` and repeat
`bun run tauri build --no-bundle` after each of the following independent
edits. Revert each edit before continuing.

- Append `export const broken: number = "not a number";` to `src/main.tsx`.
- Append `<script type="module" src="/missing-vite-module.js"></script>` to
  `index.html`.

Both stopped at `beforeBuildCommand` before compiling Gospel, with the
expected diagnostic, the previous `dist` byte-for-byte intact and no staging
directory left. `bun run build --outDir <other-directory> --manifest` also
passed and left `dist` alone. Replacing `dist` is a remove then rename;
simultaneous builds in the same checkout or interruption during the swap
are outside this guarantee. Run `python3 scripts/test_build.py` for a small
isolated regression check using the installed tools.

### Desktop launch

The first implementation started one background shell at `run()` and shared
the result with CLI lookups and child processes. Across eight alternating
pairs per profile, the normal profile improved from 715 to 539 ms, the empty
profile from 613 to 550 ms, and the slow profile from 1,197 to 535 ms.
First chat stayed at 33 ms with the normal profile. A review of early calls
found that resolving ACP credentials for delegation could still wait before
turn registration. The second implementation waits inside the cancellable
turn, awaits PATH at other async tool entry points and moves blocking workspace
Git inspection off the async worker.

**Final comparison, attempt 2.** Rebuilt the archived baseline and the
changed Rust code with identical stock assets and the same readiness and
first-chat checks as experiment 2. Used one warm-up pair and eight alternating
pairs per profile. Times are medians in ms. Each launch loaded all 80 tasks
and opened a conversation with the expected reply. No incomplete pairs.

| zsh profile | Overview before → after | Reduction | Faster pairs | Open chat before → after |
| --- | ---: | ---: | ---: | ---: |
| Local profile | 680.3 → 528.9 | 22.2% | 8/8 | 30 → 30 |
| Empty startup files | 600.2 → 510.7 | 14.9% | 6/8 | 31 → 30 |
| Empty plus 500 ms sleep | 1,179.9 → 518.1 | 56.1% | 8/8 | 29 → 31.5 |
| Isolated home, direct shell | 549.9 → 540.3 | 1.7% | 4/8 | 31.5 → 30 |

The first three cases use the shell wrapper in experiment 3. The slow case
adds `/bin/sleep 0.5` in the temporary `.zshrc`. The last case repeats the
original desktop fixture with no wrapper and an empty temporary home;
its 18 ms login cost left little room for improvement. The 4/8 result gives
no clear evidence of faster launches there. Compare within rows: baseline
launches varied, including a 1,077 ms local-profile run. All were retained.

With the local profile, the median time to the start of Tauri's setup callback
fell from 387 to 235 ms. Navigation to ready took 215 vs 214 ms. Dispatching
the background thread took about 0.03 ms versus 168 ms waiting for the
shell. This measures time on the startup thread. Tool readiness can still
lag the overview, especially with slow profiles. The measurements use warm
caches and instrumented release executables on one Mac; no network, signed
app, boot-time or Linux performance claims follow.

### Behavior and checks

- On macOS and Linux the login shell still loads the user's profile. CLI
  lookup and Gospel-launched children share the result. Explicit command
  environments take precedence and a failed discovery retains the inherited
  PATH. The parent environment stays unchanged. The ACP SDK accepts only
  UTF-8 environment values: if the recovered PATH contains invalid bytes, the
  SDK child inherits the original PATH. Direct commands keep the raw bytes.
- The isolated macOS regression holds the shell until an ACP probe yields,
  cancels that probe, then verifies MCP and ACP lookup, child PATH, unchanged
  parent PATH and failed-shell fallback. The bounded-reader tests cover
  timeouts, banners, output limits and non-UTF-8 bytes.
- `bun run check:commit`, `bun run clippy`, `bun run version:check`,
  `python3 scripts/test_build.py`, `bun run test` (610), locked Cargo tests
  (972 unit and one integration), `spock spec/` (eight models) and
  `bun run test:e2e` (three real-window smoke tests) passed.
