# Terminal GPU renderer

**v0.18.30 implementation.** The terminal shares a [WebGL pool](../../src/renderer/lib/terminal-gpu.ts) per page.
It loads the xterm WebGL addon on demand after a hardware probe. Software rendering, context loss or a disabled
GPU setting leaves the DOM renderer available. The pool gives back hidden contexts after five seconds.
[Unit tests](../../src/renderer/lib/terminal-gpu.test.ts) exercise teardown and fallback. The
[Playwright suite](../../e2e/terminal-gpu.e2e.ts) contains the browser checks and optional benchmark.

**Decision and measurements from 2 December 2026 (T05).** These results led to enabling the hardware path by
default with a device switch in Settings › Appearance › Terminal. The measurements and bundle sizes below belong
to that experiment. The current [bundle check](../../scripts/check-main-bundle.ts) sets the phone first-screen
JavaScript budget at 2,334,000 bytes.

## How it was measured

`MOMO_TERMINAL_GPU_BENCH=<file.json> bunx playwright test e2e/terminal-gpu.e2e.ts -g benchmark` (macOS, Apple M5 Pro,
Playwright 1.65.1: Chromium 159 headless shell, WebKit 27.2). One 1600×1000 px screen (219×71 cells, 12 px Menlo,
10 000 lines of scrollback) replays the same 50 000-line ANSI log (timestamps, bold colored levels, colored status,
about 125 bytes a line) through the app's own `terminal-gpu.ts`, DOM vs GPU, three replays each, alternating order, a
fresh browser per replay. Medians below.

- **burst**: 64 KB writes back to back (the terminal poll's answer budget), until xterm parsed them all.
- **paced**: 100 lines per animation frame, a log that keeps coming (500 frames).
- **scroll**: the full log, then 600 frames scrolling back through the scrollback three lines at a time.
- Frame intervals from `requestAnimationFrame` during the replay; a frame over 25 ms (1.5 vsyncs at 60 Hz) counts as
  dropped. CPU seconds of the renderer (WebContent / `--type=renderer`) and GPU processes from `ps`; Chromium's
  main-thread task time from CDP `Performance.getMetrics`; RSS growth summed over the browser's processes (WebKit's
  XPC services included).
- Engines: **chromium** on the Mac's GPU (ANGLE Metal, `--use-angle=metal`), as WebView2 draws on a hardware GPU;
  **chromium-cpu4x** the same with CDP's 4× CPU throttle, a slower computer's frame budget; **webkit**, the engine of
  the app's WKWebView (headless, "Apple GPU"); **chromium-swiftshader**, headless Chromium's software WebGL.

| engine | mode | renderer | p50 ms | p95 ms | dropped | renderer CPU s | GPU proc CPU s | main thread s | RSS Δ MB |
|---|---|---|---|---|---|---|---|---|---|
| chromium | burst | DOM | 16.7 | 16.7 | 0 | 0.45 | 0.11 | 0.26 | 247 |
| chromium | burst | GPU | 16.7 | 16.7 | 0 | 0.34 | 0.12 | 0.19 | 159 |
| chromium | paced | DOM | 16.7 | 16.7 | 0 | 2.61 | 0.84 | 1.77 | 313 |
| chromium | paced | GPU | 16.7 | 16.8 | 0 | 0.80 | 0.74 | 0.51 | 149 |
| chromium | scroll | DOM | 16.7 | 16.7 | 0 | 3.33 | 0.93 | 2.33 | 333 |
| chromium | scroll | GPU | 16.7 | 16.7 | 0 | 0.94 | 0.83 | 0.63 | 163 |
| chromium-cpu4x | burst | DOM | 16.7 | 16.8 | 4 | 2.64 | 0.19 | 1.72 | 284 |
| chromium-cpu4x | burst | GPU | 16.7 | 16.8 | 2 | 1.78 | 0.18 | 0.84 | 159 |
| chromium-cpu4x | paced | DOM | 16.7 | 33.2 | 27 | 10.40 | 0.95 | 8.16 | 349 |
| chromium-cpu4x | paced | GPU | 16.7 | 16.8 | 1 | 8.01 | 0.85 | 2.20 | 150 |
| chromium-cpu4x | scroll | DOM | 16.7 | 33.4 | 203 | 18.34 | 1.76 | 15.73 | 397 |
| chromium-cpu4x | scroll | GPU | 16.7 | 16.7 | 0 | 10.92 | 1.34 | 3.95 | 165 |
| webkit | burst | DOM | 17 | 28 | 4 | 0.77 | 0.11 | — | 334 |
| webkit | burst | GPU | 17 | 26 | 3 | 0.38 | 0.06 | — | 287 |
| webkit | paced | DOM | 17 | 25 | 23 | 4.77 | 1.09 | — | 351 |
| webkit | paced | GPU | 17 | 25 | 25 | 0.87 | 0.38 | — | 270 |
| webkit | scroll | DOM | 17 | 26 | 35 | 6.25 | 1.46 | — | 326 |
| webkit | scroll | GPU | 17 | 27 | 49 | 1.06 | 0.53 | — | 159 |
| chromium-swiftshader | paced | DOM | 16.7 | 16.7 | 0 | 6.07 | 4.26 | 2.65 | 345 |
| chromium-swiftshader | paced | GPU asked → DOM | 16.7 | 16.7 | 0 | 6.20 | 4.26 | 2.66 | 348 |

(The throttled renderer's CPU includes the throttle's own busy time; its main-thread time is the comparable figure.
All 72 replays: 0 page errors, every one ended with 10 071 buffer lines.)

## What the numbers say

- **CPU**: the GPU renderer drew the paced and scrolled log with 3.5× (Chromium main thread 2.33 → 0.63 s) to 5.9×
  (WebKit renderer 6.25 → 1.06 s) less CPU, and the GPU process worked less too (WebKit 1.46 → 0.53 s), so Reduce
  visual effects, which is about a slow GPU's blur, does not turn it off.
- **Memory**: RSS growth over the replay fell from 313–333 to 149–163 MB in Chromium and from 326–351 to 159–270 MB in
  WebKit.
- **Frames**: on the M5 Pro's full CPU both renderers hold 60 Hz in Chromium. With a 4× slower CPU the DOM renderer
  drops 27 frames of the paced log (p95 33 ms) and 203 of 600 scrolling (p95 33 ms, the scroll ran 13.4 s instead of
  10 s); the GPU renderer drops 1 and 0. Headless WebKit's `requestAnimationFrame` jitters on its own (p95 24–28 ms in
  both renderers); its dropped-frame counts overlap across replays (scroll: DOM 27/35/48, GPU 34/52/49; paced: DOM
  20/23/24, GPU 16/25/34), so WebKit showed **no frame-cadence gain and no measurable loss** in this harness, only the
  CPU and memory gain. WKWebView inside the app was not measured (Playwright cannot drive it).
- **A software GPU is worse**: forced onto SwiftShader (the scratch prototype before the module, 20 000 lines paced),
  WebGL took 28.6–37.3 s for what the DOM drew in 3.4 s, p50 117–133 ms a frame, 201 of 202 frames dropped. The module
  therefore asks only a hardware GPU: on SwiftShader the GPU renderer asked stays on the DOM (row above, identical to
  DOM).

## Lifecycle checks (`e2e/terminal-gpu.e2e.ts`, Chromium on Metal and WebKit, 7 cases)

- `WEBGL_lose_context` on a drawing pane: after the addon's 3 s restore wait the pane is on the DOM renderer with the
  same buffer text, length and cursor, the same selection string, the selection painted (`.xterm-selection` boxes),
  no canvas left, 0 live contexts, no page error; it stays on the DOM when used again.
- Three panes, one closed: 3 → 2 live contexts at once. Ten panes: 8 draw with the GPU, the 2 oldest with the DOM;
  focusing the oldest takes the slot of the pane used longest ago (8 live throughout). All closed: **0 live contexts**.
  The switch turned off under two open panes: 0 live contexts.
- No WebGL (`getContext` refused) and an addon that throws when built: the DOM renderer draws the text, no context is
  made or left, no page error. Headless Chromium's SwiftShader: the probe says no, no context.
- `src/renderer/lib/terminal-gpu.test.ts` (11 cases) covers the same paths plus the hidden page (contexts given back
  5 s after hidden, nothing rebuilt when shown sooner), a second loss stopping the page, the software mark and the
  setting under open panes, and a pane closed while the chunk loads.

## Bundle measured in December 2026

The phone's first screen loaded 2,225,190 bytes of JavaScript (budget 2,260,334), none of it a terminal chunk. The addon was its own chunk,
`xterm-webgl` (112,678 bytes, 26,720 brotli), loaded the first time a terminal mounts on a hardware GPU with the switch
on. The xterm chunk itself was 371,098 bytes.
