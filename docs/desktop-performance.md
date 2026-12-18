# Windows desktop performance

On this Windows 11 machine, GPUI used 246 MiB less private resident memory during the later idle period on repeat launches. Project times were similar at 2.39 s on GPUI and 2.40 s on Electron. Opening the last page of a saved 1,002-entry conversation took 44.0 ms on GPUI and 599.8 ms on Electron. GPUI used more CPU in the later idle observation and had a higher median input time on repeat launches.

Measured on 2026-12-18. [Paired launch samples](./desktop-performance.csv) contain all 36 measured runs and the per-key timings. This comparison covers local UI and service startup. It excludes model inference, network response times, GPU memory and the side browser.

## Packages

| Windows x64    | Electron |   GPUI | Change |
| -------------- | -------: | -----: | -----: |
| Unpacked (MiB) |   545.64 | 166.18 | -69.5% |
| ZIP (MiB)      |   207.18 |  55.02 | -73.4% |
| Files          |      886 |     75 | -91.5% |

Both ZIPs contain the complete release directory, compressed with Windows `tar -acf`. GPUI ships the Rust executable, the Node.js runtime, the TypeScript services, terminal binaries and licenses. Its feature set differs from the original. For example, the embedded browser is absent. The measured size change includes these differences.

The measured GPUI ZIP has SHA-256 `a9c9e59e0c8ab4c368e6bf590a93d8eb01094899de2c008a9af4ad78ca685f22`. All 75 files in it matched the tested directory. A clean service build from the committed source matched all 46 packaged service entries byte for byte.

## Desktop measurements

Each scenario uses six pairs. Alternate the first build in each pair and close it before opening the other. The tables show medians across runs except for the pooled input percentiles. A lower elapsed time means a shorter wait. A lower CPU value means less processor time over that interval. Change is relative to the Electron value, calculated before display rounding.

### New profiles

Use a new application profile with one saved project and no prior sessions for each run. The benchmark does not flush the OS file cache.

| Metric                               | Electron |  GPUI | Change |
| ------------------------------------ | -------: | ----: | -----: |
| First visible window (ms)            |      842 |   495 | -41.1% |
| First visible project (ms)           |     2293 |  1959 | -14.6% |
| Private working set (MiB)            |    512.7 | 176.7 | -65.5% |
| Private working set at 34-36 s (MiB) |    431.8 | 176.7 | -59.1% |
| Sum of working sets (MiB)            |    880.9 | 273.9 | -68.9% |
| Private bytes (MiB)                  |    825.5 | 310.3 | -62.4% |
| Processes                            |        6 |     3 | -50.0% |
| Idle CPU at 18-36 s                  |    4.55% | 1.39% | -69.5% |
| Key to visible glyph, p50 (ms)       |     13.4 |  13.5 |  +0.8% |
| Key to visible glyph, p95 (ms)       |     35.1 |  34.8 |  -0.8% |

The median per-run capture cost was 12.0 ms for Electron and 11.3 ms for GPUI. Input measurements include this cost and polling delay. Small differences can be sampling noise.

### Repeat launches

Reuse one profile per build. Discard the first launch of each and measure the next six. Reset the saved window bounds before each launch to keep the client area stable.

| Metric                               | Electron |   GPUI | Change |
| ------------------------------------ | -------: | -----: | -----: |
| First visible window (ms)            |      837 |    548 | -34.5% |
| First visible project (ms)           |     2397 |   2386 |  -0.5% |
| Private working set (MiB)            |    506.6 |  176.5 | -65.2% |
| Private working set at 34-36 s (MiB) |    434.0 |  176.4 | -59.3% |
| Private working set at 42-72 s (MiB) |    422.0 |  176.5 | -58.2% |
| Sum of working sets (MiB)            |    874.2 |  273.6 | -68.7% |
| Private bytes (MiB)                  |    817.3 |  310.1 | -62.1% |
| Processes                            |        6 |      3 | -50.0% |
| Idle CPU at 18-36 s                  |    4.68% |  1.08% | -76.9% |
| Idle CPU at 42-72 s                  |   10.41% | 11.82% | +13.5% |
| Key to visible glyph, p50 (ms)       |     13.1 |   19.9 | +51.8% |
| Key to visible glyph, p95 (ms)       |     34.8 |   34.8 |  -0.1% |

The median per-run capture cost was 12.3 ms for Electron and 10.8 ms for GPUI. Input measurements include this cost and polling delay. Small differences can be sampling noise.

The 11 ms gap between project times is smaller than the 50 ms polling interval. GPUI showed a higher median key-to-glyph time on repeat launches. The two p95 values were within 1 ms of each other.

### History with 1,002 entries

Start each run with a fresh copy of the same database and no conversation open. The fixture contains 251 user messages, 501 agent messages and 250 tool entries, plus a turn-end marker. Time the click separately from launch.

| Metric                                          | Electron |  GPUI | Change |
| ----------------------------------------------- | -------: | ----: | -----: |
| First visible window (ms)                       |      821 |   528 | -35.7% |
| First visible project (ms)                      |     2302 |  1953 | -15.2% |
| Click to last reply (ms)                        |    599.8 |  44.0 | -92.7% |
| Private working set before the click (MiB)      |    515.1 | 176.4 | -65.8% |
| Private working set after opening (MiB)         |    547.8 | 179.2 | -67.3% |
| Private working set 12-14 s after opening (MiB) |    473.5 | 179.2 | -62.2% |
| Sum of working sets (MiB)                       |    919.1 | 277.9 | -69.8% |
| Private bytes (MiB)                             |    903.2 | 312.1 | -65.4% |
| Processes                                       |        6 |     3 | -50.0% |
| Idle CPU, 4-14 s after open                     |   10.13% | 0.86% | -91.5% |

The last reply appeared in 588.8 to 604.5 ms on Electron and 35.0 to 52.7 ms on GPUI. The test stops at a readable final page. Older pages can still load on demand.

## Memory and CPU over time

With a new profile, Electron released memory about 30 seconds after the window appeared. Its private working set had a median of 512.7 MiB across the observation and 431.8 MiB over the final three samples. GPUI stayed at 176.7 MiB in both measurements. We extended the repeat launches to see how much of the difference persisted.

On repeat launches, GPUI used less CPU from 18 to 36 seconds after the window appeared. From 42 to 72 seconds, Electron used 10.41% of one logical core and GPUI used 11.82%. These short intervals do not measure long-term power consumption.

On the first measured repeat launch, both versions wrote agent update and ACP registry caches. The once-per-second samples showed as many as 19 processes on Electron and 15 on GPUI. The shared [host](../src/agent-host/host.ts) schedules [agent and registry checks](../src/agent-host/agents.ts) after initial detection. The later CPU measurements include this background work.

After seeing these bursts, we added a separate process-tree sample for the last four repeat-launch pairs. It covers seconds 40 to 60 after process creation, before the scheduled checks. We measured CPU in one-second increments on those same launches.

| CPU, % of one logical core           | Electron |  GPUI | Change |
| ------------------------------------ | -------: | ----: | -----: |
| 40-60 s from launch, last four pairs |    0.98% | 1.41% | +44.0% |

## Local agent discovery

GPUI can show the project list and open saved sessions while the service detects installed agents. The agent list can arrive several seconds later.

We started the packaged Node.js service directly with six new profiles and timed each response from process launch. Each first catalog contained the saved project. Each agent list contained Codex and Antigravity. Because the service runs alongside the UI, the durations below overlap the desktop startup timings.

| Response (ms)   |       1 |       2 |       3 |        4 |       5 |       6 |  Median |
| --------------- | ------: | ------: | ------: | -------: | ------: | ------: | ------: |
| Project catalog | 1444.77 | 1427.82 | 1431.10 |  1505.81 | 1501.92 | 1498.30 | 1471.54 |
| Agent list      | 9906.84 | 8787.17 | 7842.27 | 10613.95 | 9348.00 | 8180.81 | 9067.59 |

## Method

- **Machine.** Windows 11 Pro x64 build 26200, Intel Core i9-14900HX, 32 GB RAM, 125% display scale, English UI and light theme. Use one machine and leave OS caches intact. These measurements do not cover a cold boot or other operating systems.
- **Original.** Build `b47bb779` with the frozen lockfile, `pnpm build:only` and the unpacked Windows target of Electron Builder using Electron 44.9.2. Measure size on that build. For timed launches only, require a temporary user-data directory and skip protocol registration, login-item synchronization and shortcut updates in the packaged main process. The hashes of 7,727 of the 7,728 entries in the original application archive matched the measurement copy. Only the main entry point changed. Skipping those calls protects the user account and omits that work from the original timings.
- **Native.** Use the release desktop from `7556701b` packaged with `pnpm package:gpui`. Set `KETTU_GPUI_DATA_DIR` to a temporary parent directory and run `Kettu.exe --live --en --light --size 1282x823`. Both builds run their real local services, skip onboarding and use the same small project. Electron selects the project automatically. GPUI lists it and waits for selection.
- **Startup.** Start a monotonic stopwatch immediately before creating the process. Check about every 2 ms for a visible, uncloaked main window that Windows does not report as hung. Look for the saved folder icon in the sidebar with `PrintWindow` at roughly 50 ms intervals. Both times start at process launch. Client sizes were 1604 x 1026 and 1603 x 1029 physical pixels, respectively.
- **Idle.** Wait 18 s after the window first appears. Observe the idle workbench for 18 s. Sample it again from 42 to 72 s on measured repeat launches. In the history case, open the saved session after the same wait and observe it from 4 to 14 s after the final reply appears. The tested window was in the foreground for all 4,560 process samples.
- **Process tree.** Sum the root and descendants, including the bundled Node.js host or the Chromium helpers. Once a second, record private working set, total working set and private bytes. Take the median within each run before comparing runs. The private working set tracks resident memory unique to those processes. Working sets can double-count shared pages, and private bytes include committed memory that may be paged out.
- **CPU.** Sample cumulative kernel and user time every 200 ms. Divide the increase by wall time over the observation period. A value of 100% uses one logical core. Very short processes can finish between samples.
- **Input.** After observing idle behavior, post 16 W key presses to the composer, 118 to 148 ms apart plus measurement time. Time the first capture showing at least 12 additional dark pixels per character. Clear the input and verify the pixels returned to baseline without sending a message. Pool 96 samples per build and scenario. Use the median and nearest-rank p95. This measures software capture latency. Physical display latency can differ.
- **History.** Seed a synthetic session using the test host and `/large-history`. Copy the same thread database, search index and session metadata into each profile. After clicking the row, require both the final user prompt and inline code in the last reply to be visible in the captured conversation. Check both again one second later. Compare the position, kind and JSON content of all entries against the seed after every run.

## Reading the samples

In the CSV, `pair` identifies the two runs in each comparison and `order` gives their start order. Time columns use milliseconds. Sizes use MiB (1,048,576 bytes). `one_core_pct` uses a 0 to 100 scale per logical core. `keys_ms` contains space-separated timings in input order. Columns prefixed with `late_` cover the additional observation from 42 to 72 seconds. `private_ws_series_mib` and its late counterpart list the per-second private memory samples in order. For the last four repeat-launch pairs, `interval_cpu_ms_series` contains 33 CPU time increments for seconds 40 to 73 from process creation. The `quiet_` fields summarize the first 20 increments. Empty fields mark measurements outside that scenario.

All measured processes closed normally with exit code zero. Retain the machine, workload, build flags and observation periods when comparing a later build. Avoid extrapolating these figures to a different machine or a feature that the native client does not yet implement.
