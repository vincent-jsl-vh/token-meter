# Token Meter

A lightweight, native desktop floating widget and dark-glass analytics dashboard built with **Rust + GPUI 0.3.0** for monitoring real-time and historical AI coding token usage across **Antigravity**, **Claude Code**, **Codex**, and **Cursor** — with optional opt-in support for **WorkBuddy** and **OpenCode**.

## Features

- **Circular Floating Orb**: Compact 62px dark-glass desktop badge driven by a continuous-time EWMA live token rate (45s half-life, 3s recent-file scan) with smooth exponential coast-down (`Idle` → `Walk` → `Bike` → `Car` → `Plane` → `Rocket`), procedurally animated vector speed icons (walking figure, rotating bike spokes, zooming car, gliding plane, flickering rocket), hover rate + active model tooltip, smooth dragging with persisted position, and click-through outside the circle.
- **Dark-Glass Stats Card**:
  - Jewel-cut **segmented 180° semi-circular arc gauge** with parallel gaps, rounded corners, luminous gradients, crisp 1px rim highlights, and bidirectional hover linking with the model list.
  - **Agent-Brand Grouping & 1:1 Palette**: Groups usage cleanly by `(Model, Agent)` with dedicated brand icons and color families (**Antigravity** Electric Blue, **Claude Code** Coral-Champagne, **Cursor** Mint-Emerald, **Codex** Porcelain-Silver, plus optional **WorkBuddy** Indigo-Violet and **OpenCode** Amber-Gold) and clean model normalization across global and domestic LLMs (Gemini, Claude, GPT, DeepSeek, Hunyuan, Qwen, GLM, Kimi, MiniMax, Doubao).
  - **Top 5 Models List** with split right-aligned progress bars and click-to-expand inline drawers (`Input` / `Output` / `Cache Read` / `Cache Write` + tool call count).
  - **Other Models** dashed card with inline scrollable expansion.
  - **Interactive Date Range Picker** (`总量` / `今日` / `7天` / `30天` / `本月` + visual calendar grid).
  - **Daily Trend Stacked Bar Chart** inside the same card footprint with Y-axis K/M/B scaling, X-axis dates, legend, and per-day breakdown on hover.
  - **Filter & Options Popover**: Per-tool filter pills, live **Source Enable/Disable Toggles** (core 4 enabled by default; optional WorkBuddy & OpenCode detected automatically and toggleable with one click), `含缓存全量` vs `去缓存 (In+Out)` metric toggle, configurable **Cursor Sync Frequency** (`1 天` default / `6 小时` / `1 小时` / `仅手动` + explicit `立即同步`), Always-on-Top toggle, and Show Orb toggle.
  - **High-DPI Share PNG Export**: Renders a 2× PNG matching the dark stats card, saves it under your app data `exports/` directory, and copies it directly to the system clipboard.
- **Privacy First**: Reads only local token-count telemetry logs (and optional `cursor-usage` CLI totals). Never reads auth credentials, API keys, cookies, or `auth.json`.

## Data Sources

| Agent | Source |
|---|---|
| **Antigravity** | `~/.gemini/antigravity/brain/*/.system_generated/logs/transcript.jsonl` |
| **Claude Code** | `~/.claude/projects/**/*.jsonl` (deduplicated streaming chunks) |
| **Codex** | `~/.codex/sessions/**/rollout-*.jsonl` (non-negative cumulative deltas) |
| **Cursor** | Optional background `cursor-usage` CLI (cached permanently for past months; auto-sync defaults to once every 24h and is configurable in-app, never blocks startup) |
| **WorkBuddy** *(opt-in)* | `~/.workbuddy/projects/**/*.jsonl` & `~/.workbuddy-ai/projects/**/*.jsonl` |
| **OpenCode** *(opt-in)* | `~/.local/share/opencode/storage/message/**/*.json` (or `$XDG_DATA_HOME` / `%APPDATA%\opencode`) |

## Build & Run

Requires **Rust 1.85+ (edition 2024)** and Cargo.

### Windows

```powershell
cargo test
cargo build --release
.\target\release\token-meter.exe
```

- Starts cleanly in **Floating Orb + System Tray** mode (no console window in release builds).
- Left-click tray icon or circular orb to expand/collapse the stats card; right-click tray icon for quick toggles (Orb visibility, Always-on-Top, Autostart, Refresh, Quit).
- Press `Esc` or click outside the card to collapse.
- Config & caches live in `%APPDATA%\token-meter\`.

### macOS

```bash
cargo test
cargo build --release
./target/release/token-meter
```

- Config & caches live in `~/Library/Application Support/token-meter/`.
- Autostart manages `~/Library/LaunchAgents/com.tokenmeter.app.plist` (disabled by default).
- Share PNG clipboard copy uses `osascript` (`«class PNGf»`).

### Linux

```bash
cargo test
cargo build --release
./target/release/token-meter
```

- Config & caches live in `$XDG_CONFIG_HOME/token-meter` (or `~/.config/token-meter`).
- Autostart manages `~/.config/autostart/token-meter.desktop` (disabled by default).
- Share PNG clipboard copy uses `wl-copy` (Wayland) with `xclip` (X11) fallback.

## Optional CLI Flags

- `--start-expanded` / `--card`: Launch directly into the expanded stats card.
- `--trend`: Launch directly into the Daily Trend stacked bar chart view.
- `--trend-monthly`: Launch directly into the Monthly Trend (`按月`) stacked bar chart view.
- `--open-date-picker` / `--open-filter`: Launch with the corresponding popover open.
- `--no-blur-collapse`: Keep card open when focus moves to another window.
- `--export-share <path.png>`: Export a 2× Share PNG to `<path.png>` after initial local refresh.
- `--demo-tier <idle|walk|bike|car|plane|rocket>`: Preview a specific animated orb speed tier (optional `--demo-phase <radians>`).
- `--enable-source <workbuddy|opencode|...>`: Enable an optional source in-memory for the session without modifying `config.json`.
- `--tool-filter <antigravity|claude_code|codex|cursor|workbuddy|opencode>`: Start with the card filtered to a specific source.
