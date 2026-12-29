# AssetVault

[中文](README.md) | **English** | [日本語](README.ja.md)

> A local-first, offline-ready asset library, dual-screen avatar modding workspace, and AI modding assistant built for **BOOTH / Unity / VRChat** creators.  
> Powered by **Tauri 2 + Rust (axum 0.8) + React 19** — lightweight, single-binary portable, indexing in-place by default **without ever moving or modifying your original asset files**.

![Version](https://img.shields.io/badge/version-0.9.0-5e9eff?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-1.85%2B-f74c00?style=flat-square)
![Tauri](https://img.shields.io/badge/Tauri-2-24c8db?style=flat-square)
![React](https://img.shields.io/badge/React-19-61dafb?style=flat-square)
![License](https://img.shields.io/badge/license-MIT-b18aff?style=flat-square)

![AssetVault Asset Grid & Avatar Filter](docs/images/grid.webp)

---

## Core Features

### 🗂 Ingestion, Gallery, Auto-Classification & BOOTH Integration
- **Local Import, Live Folder Watch & Safe Copy**: Drag-and-drop archives/files, browse local files, or scan library roots. Supports both *Register In-Place* and *Copy to Destination* (remembers last import mode & folder, streaming copy + SHA-256 verification + original `mtime` preservation + filename collision guard). Includes a Rust `notify` inbox watch daemon that waits for download completion, deduplicates, auto-queues imports, and notifies via Toast.
- **BOOTH Auto-Enrichment & Trilingual Chrome/Edge Extension (v1.3.0)**: Paste a BOOTH item URL or use the companion browser extension (`apps/booth-extension`, localized via `_locales/{zh_CN,en,ja}`) to automatically fetch title, description, tags, pricing, and full cover/gallery images. Supports `booth-library-manager://` protocol registration.
- **Auto-Classification & Alias-Aware Avatar Matching**: Built-in v4 taxonomy rule engine (16 top categories / 107 nodes) and 6-source avatar alias matcher (CN/JP/EN names, Katakana/Hiragana folding, and word-boundary guards), while strictly protecting manual user classifications.
- **High-Res Lightbox Gallery**: One-click hover preview or full-screen lightbox with zoom/pan (50%–400%), keyboard navigation, filmstrip thumbnails, portable relative media paths, and cache compaction.

### 🛠️ Dual-Screen Modding Mode & Built-In AI Modding Agent
- **Modding Workspace**: Resizable split-pane layout with drag-reorderable right-hand tabs; drag asset cards directly from the left library pane into **Quick Inspect**, **Import Workbench**, or **AI Assistant**.
- **Built-In AI Modding Agent & Standard MCP Server (`/api/mcp`)**:
  - **Per-Project History & Quick Switching**: Automatically tracks chat threads per Unity project with AI auto-naming, inline rename, full-reply copy, non-destructive regenerate, top-bar quick provider/model switching, and persistent "My Modding Preferences" global instructions.
  - **18 Specialized VRChat Modding Tools & 8 Auto-Triggered Skills**: Includes `read_item_readme` (reads archive `Readme.txt`/`説明書`), `inspect_unity_blendshapes`, `inspect_unity_materials`, `inspect_unity_physbones`, `inspect_unity_hierarchy`, `audit_avatar_setup` (FX Write Defaults, 256-bit parameters & broken animation path static checker), `capture_unity_viewport` (live Unity viewport visual inspection), and safe Modular Avatar write tools — also exposed via standard JSON-RPC 2.0 `POST /api/mcp` for Claude Code / Cursor / Codex.
  - **Pre-Write Time Machine Auto-Snapshots**: Automatically takes a deduplicated snapshot before AI modifies Unity, cleanly separated into `All / My Snapshots / AI Snapshots` in Time Machine.
  - **Multi-Provider API, Multimodal & Context Controls**: Supports DeepSeek, OpenAI, Anthropic, Gemini, Qwen, Zhipu GLM, Kimi, Doubao, OpenRouter, and custom OpenAI-compatible endpoints (transparently encrypted via Windows DPAPI); drag asset cards or paste screenshots, with ≥80% context warnings and one-click compaction.
- **Unified Unity Companion Tools**:
  - **Import Workbench**: Inspect avatar compatibility evidence and package policies, build `.unitypackage` import plans, and execute/verify imports via Unity MCP.
  - **Avatar Loadouts**: Manage multiple outfit loadouts per avatar with package version pinning, project readiness checks, and one-click outfit extraction from the active Unity Avatar.
  - **Selection Lookup**: Multi-select files, folders, or Hierarchy Prefabs in Unity and trace them back to their original library assets inline.
  - **Avatar Health & Local VRChat SDK Build Measurement**: Inspect 13 performance metrics, expression budgets, and 29 diagnostic rules (with one-click Unity object locating), and trigger local VRChat SDK avatar builds via Unity MCP to measure download and uncompressed bundle sizes.
  - **Project Time Machine**: Create named Unity project snapshots, review concise context-only red/green text & YAML diffs, and safely restore with automatic pre-restore backups.

### 🔍 Full CN/EN/JA i18n, Multilingual Search & AI Translation
- **Complete Trilingual i18n & L10n**: Main UI, all sub-panels & dialogs, 107 built-in categories, native Tauri tray menu & OS file dialogs, and the BOOTH browser extension all support English / 简体中文 / 日本語 (follow system or live-switch in Settings, with lazy-loaded locale bundles).
- **Search 2.0 + CN/JP/EN Synonym Expansion**: Built-in VRChat/BOOTH synonym dictionary (with custom synonym support) so Chinese, Japanese, and English queries find cross-language items seamlessly; supports `@Avatar` aliases, BOOTH IDs, and facet filtering.
- **Centralized Target-Language AI Translation**: Choose your preferred translation target language once in Settings (Follow UI / zh-CN / zh-TW / English / 日本語 / 한국어) for one-click translation of item titles, descriptions, and archive text/README previews with local caching.
- **Batch Organization & Atomic Undo**: Batch-assign categories, add/remove tags, or add items to loadouts with verifiable atomic undo snapshots.

### 📦 Zero-Extract Archive Browsing, Drag-to-Unity & One-Click Unpack
- **Universal Archive Support**: Powered by `bsdtar (libarchive)` for `.zip`, `.7z`, `.rar` (including nested archives), and `.unitypackage` tree browsing with inline image and text/YAML previews.
- **Drag into Unity & Quick Extract**: Drag files directly out of archives into the Unity Project window, or extract whole archives/subfolders to a temp folder and open Explorer in one click.

### 🛡️ Library Maintenance & Lightweight Desktop Experience
- **Automated Full-Library Migration**: Stream-copy an entire library root to a new drive with independent read-back SHA-256 verification while preserving item and file timestamps.
- **Safe Cleanup & Consistent Backups**: Duplicate cleanup re-verifies the keeper copy on disk before trashing; local backups support automatic retention pruning and atomic startup restore (`apply_pending_restore`) with `pre-restore-*` rollback retention.
- **Desktop Integration**: Launch on startup, start minimized to tray, close-to-tray WebView release (~**39.5 MB** Private memory in tray, ~**16 MB** WS backend-only), Windows/OpenClash system proxy auto-detection & hot-reload, saved window bounds, lightweight blur-free UI mode, and system theme sync.

---

## Keyboard Shortcuts

| Shortcut | Scope | Action |
| :--- | :--- | :--- |
| `Ctrl + K` | Global | Focus search bar |
| `←` / `→` | Item Detail / Lightbox | Previous / next item or full-res image |
| `Ctrl + S` | Item Notes | Save current item notes |
| `+` / `-` / `0` | Lightbox | Zoom in, zoom out, reset zoom |
| `Esc` | Global Overlay Stack | Close overlays layer by layer |

---

## Quick Start

### Prerequisites
- **Rust toolchain** (`rustc` / `cargo`, 1.85+ recommended)
- **Node.js 22+** (to build the React frontend)
- Windows 10/11 (built-in `tar.exe` / `bsdtar` for `.zip`/`.7z`/`.rar` support and WebView2 Runtime)

### Build Frontend & Desktop Binary

```bash
git clone https://github.com/elysia-5201/asset-vault.git
cd asset-vault

# 1. Install frontend dependencies and build Web bundle (apps/web/dist)
npm install
npm run build:web

# 2. Build Release desktop binary (Tauri 2 + embedded Rust axum backend)
cargo build --release -p asset-vault-desktop
```

The executable is generated at `target/release/asset-vault-desktop.exe`. Place it alongside `web-dist/` (copied from `apps/web/dist`) to run as a standalone portable app. Data is stored in the adjacent or parent `data/` directory (overridable via `ASSETVAULT_DATA`).

### Run Rust Backend Server Only (Web Mode)

```bash
npm run build:web
cargo run --release -p av-server
```

Open [http://127.0.0.1:7317](http://127.0.0.1:7317) in your browser.

---

## Development Commands & Structure

```bash
npm run dev:web                  # Vite frontend dev server
npm run typecheck                # TypeScript type check
npm run test:web                 # Frontend & trilingual i18n guard tests (100 tests)
npm run build:web                # Production web build (code-split & lazy locales)
cargo test --workspace           # Rust unit + temp-DB E2E integration tests
npm run release:tauri            # Verify, build, and package portable zip (dist-release/)
```

```text
asset-vault/
├─ crates/
│  ├─ av-core/           # Path normalization, search lexer, CN/JP/EN synonyms, AI translation, WebP/images, BOOTH/proxy, archive engine, taxonomy
│  ├─ av-db/             # rusqlite + r2d2 pool, SQLite+FTS5 schema & idempotent migrations/seeding
│  └─ av-server/         # axum 0.8 HTTP API (domain_a~d), Tokio job/search worker, temp-DB E2E tests
├─ apps/
│  ├─ tauri/             # Tauri 2 desktop shell (tray, autostart, protocol, native drag, window bounds)
│  ├─ web/               # React 19 + Vite 8 UI, Modding Workspace & AI Agent panel
│  └─ booth-extension/   # Chrome / Edge BOOTH companion extension
├─ packages/
│  └─ core/              # Shared frontend TypeScript contracts & utilities
├─ config/               # Default configuration & seed data
└─ docs/                 # Architecture, API contracts & feature documentation
```

> **Rollback Baseline**: The frozen pre-migration Electron release is preserved under Git tag [`v0.7.2-electron-stable`](https://github.com/elysia-5201/asset-vault/releases/tag/v0.7.2-electron-stable).

---

## Documentation

- [Search 2.0](docs/search-2.0.md) — Multilingual query syntax, indexing & benchmarks
- [Avatar Workbench](docs/avatar-workbench.md) — Compatibility evidence & Unity import pipeline
- [Category Taxonomy](docs/categories-v3.md) — Category hierarchy, classifier rules & batch actions
- [Scan Preview](docs/scan-preview.md) — In-place change detection & safe apply flow
- [HTTP API Contract](docs/api.md) — Local backend API reference

---

## Feedback & License

Please report bugs or feature suggestions via [GitHub Issues](https://github.com/elysia-5201/asset-vault/issues) (remember to redact personal file paths in screenshots/logs).

Licensed under the [MIT License](LICENSE).
