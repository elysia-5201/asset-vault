# AssetVault

**中文** | [English](README.en.md) | [日本語](README.ja.md)

> 面向 **BOOTH / Unity / VRChat** 创作者的本地离线优先素材库、双屏改模工作台与 AI 改模助手。  
> 基于 **Tauri 2 + Rust (axum 0.8) + React 19** 构建，轻量低内存、单文件便携，默认就地索引，**绝不擅自改写原始素材文件**。

![Version](https://img.shields.io/badge/version-0.9.0-5e9eff?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-1.85%2B-f74c00?style=flat-square)
![Tauri](https://img.shields.io/badge/Tauri-2-24c8db?style=flat-square)
![React](https://img.shields.io/badge/React-19-61dafb?style=flat-square)
![License](https://img.shields.io/badge/license-MIT-b18aff?style=flat-square)

![AssetVault 素材网格与 Avatar 筛选](docs/images/grid.webp)

---

## 核心特性

### 🗂 收录、画廊、自动归类与 BOOTH 联动
- **本地导入、实时目录监听与安全复制**：支持拖入压缩包/文件、浏览选择与扫描目录；支持「原位置登记」或「复制到指定目录」（自动记忆上次导入模式与目录，流式复制 + SHA-256 校验 + 保留原文件 `mtime` + 同名冲突保护）；内置基于 `notify` 的收件箱目录实时监听守护进程，下载落盘自动去重入队并弹出 Toast 提醒。
- **BOOTH 自动补全与三语 Chrome/Edge 扩展（v1.3.0）**：粘贴 BOOTH 商品链接或通过配套浏览器插件（`apps/booth-extension`，支持 `_locales/{zh_CN,en,ja}` 自动跟随浏览器语言）一键收录，自动抓取商品描述、标签、价格与高清封面/图集；支持 `booth-library-manager://` 协议接管。
- **自动分类与别名感知 Avatar 匹配**：内置 v4 分类体系（16 主类 / 107 节点）规则引擎与 6 来源 Avatar 别名匹配器（兼容中日英名称、片假名/平假名折叠与词边界防误判），同时严格保护用户手工分类。
- **高清大图画廊灯箱**：支持卡片悬停一键看图、全屏缩放平移（50%–400%）、底部胶片条切图，以及相对路径便携媒体存储与缩略图缓存整理。

### 🛠️ 双屏改模模式（Modding Workspace）与 AI 改模助手
- **双屏改模工作台**：左右可拖拽调节分栏宽度、右侧标签页支持拖拽自定义顺序，左侧素材卡片可直接拖入右侧「速览」「导包工作台」或「AI 助手」。
- **内置 AI 改模助手（Modding AI Agent）与标准 MCP Server（`/api/mcp`）**：
  - **按工程自动隔离历史对话**：切换 Unity 工程自动打开对应历史会话，支持 AI 自动命名、手动重命名、一键复制回复与无损重新生成；顶部快捷下拉随时切换已配置厂商/模型，并可持久保存「我的改模偏好」全局指令。
  - **18 个 VRChat 专用改模工具与 8 项自动匹配技能**：内置 `read_item_readme`（直读压缩包内 `Readme.txt`/`説明書`）、`inspect_unity_blendshapes`、`inspect_unity_materials`、`inspect_unity_physbones`、`inspect_unity_hierarchy`、`audit_avatar_setup`（FX Write Defaults 混用 / 256-bit 参数额度 / 断链动画路径静态审计）、`capture_unity_viewport`（Unity 视口实时截图自检）及 Modular Avatar 安全写工具，同时通过 `POST /api/mcp` 暴露标准 JSON-RPC 2.0 MCP 端点供 Claude Code / Cursor / Codex 外部复用。
  - **AI 写入前自动时间机器快照**：AI 首次修改 Unity 前自动拍增量去重快照，并在时间机器中与用户手动快照分组区分（`全部 / 我的快照 / AI 快照`）。
  - **多厂商 API、多模态与长上下文管理**：统一配置 DeepSeek / OpenAI / Anthropic / Gemini / 通义千问 / 智谱 GLM / Kimi / 豆包 / OpenRouter 及自定义 OpenAI 兼容接口（Windows DPAPI 透明加密）；支持拖拽素材卡片、粘贴/拖入截图提问、上下文 ≥80% 提醒与一键压缩。
- **一体化 Unity 工具集成**：
  - **导包工作台**：按 Avatar 查看素材证据与打包策略，生成 `.unitypackage` 导入计划并通过 Unity MCP 执行与校验。
  - **搭配清单（Loadouts）**：按 Avatar 管理多套穿搭方案、版本锁定与工程齐备度核对，并支持从当前 Unity Avatar 反向提取穿搭。
  - **查选中项**：支持多选文件/文件夹与 Hierarchy Prefab，内联反查库内原始素材与包内路径。
  - **Avatar 体检与 VRChat SDK 本地构建测算**：一键读取 Unity 场景/Prefab 的 13 项性能指标、表达式配额与 29 条诊断规则（支持精准定位对象），并可直接通过 Unity MCP 调用 VRChat SDK 本地构建测算下载与未压缩包体大小。
  - **工程时间机器**：创建工程命名快照、以精简上下文红绿 Diff 对比文本/YAML 变更，并在恢复前自动留存安全备份。

### 🔍 全站中/日/英多语言、跨语种检索与 AI 翻译
- **完整中/日/英 i18n 与 L10n**：主界面、全部设置与子面板、107 项内置分类、Tauri 原生系统托盘菜单与文件选择弹窗、以及 BOOTH 浏览器扩展均原生支持简体中文 / 日本語 / English（可跟随系统或随时热切换，前端词典按需懒加载拆包）。
- **Search 2.0 + 中日英同义词扩展**：内置 VRChat/BOOTH 常用词中日英同义词库（支持自定义词条），中文可直接搜到日文/英文商品，支持 `@Avatar` 别名、BOOTH 编号与分面筛选。
- **统一目标语言 AI 翻译**：在设置中统一指定翻译目标语言（跟随界面语言 / 简中 / 繁中 / English / 日本語 / 한국어），支持商品标题/说明与压缩包内文本/Readme 预览一键翻译及本地缓存。
- **多选批量整理与原子撤销**：批量调整分类、增删标签、加入搭配清单，关键操作自动记录可校验撤销快照。

### 📦 全格式压缩包直览、大文件拖出与一键解压
- **免解压浏览全格式**：借助 `bsdtar (libarchive)` 原生支持 `.zip` / `.7z` / `.rar`（含嵌套压缩包）与 `.unitypackage` 目录树浏览、图片与文本/YAML 在线预览。
- **拖入 Unity 与一键解压**：支持将包内文件直接拖出至 Unity Project，或对整包/子目录一键解压到临时目录并打开资源管理器。

### 🛡️ 库维护中心与轻量化桌面体验
- **全自动素材库迁移**：支持一键将整个素材库目录流式复制到新磁盘，逐文件独立回读校验 SHA-256 与数据库记录，迁移完成后原样保留条目与文件时间戳。
- **安全清理与一致性备份**：重复文件清理前强制磁盘复核保留副本（防止误删唯一有效文件）；本地一致性备份支持保留份数自动裁剪，队列恢复会在下次启动打开数据库前自动原子换库并保留 `pre-restore-*` 回滚副本。
- **桌面常规与系统集成**：开机自启、启动静默进托盘、关闭按钮进托盘释放 WebView（托盘常驻约 **39.5 MB** Private 内存，纯后端约 **16 MB** WS）、Windows/OpenClash 系统代理自动识别与热重载、窗口位置大小记忆、轻量去毛玻璃模式与主题跟随系统。

---

## 常用快捷键

| 快捷键 | 作用域 | 说明 |
| :--- | :--- | :--- |
| `Ctrl + K` | 全局 | 聚焦搜索框 |
| `←` / `→` | 素材详情 / 图集灯箱 | 切换上一条/下一条素材，或上一张/下一张高清图 |
| `Ctrl + S` | 素材详情备注 | 保存当前素材备注 |
| `+` / `-` / `0` | 图集灯箱 | 放大、缩小、重置缩放 |
| `Esc` | 全局分层 | 逐层关闭当前浮层（选包面板 → 灯箱 → 弹窗 → 抽屉 → 侧栏） |

---

## 快速开始

### 环境要求
- **Rust 工具链**（`rustc` / `cargo`，建议 1.85+）
- **Node.js 22+**（用于构建 React 前端）
- Windows 10/11（自带 `tar.exe` / `bsdtar` 用于 `.zip`/`.7z`/`.rar` 统一解析，以及 WebView2 运行时）

### 构建前端与运行 Rust 桌面版

```bash
git clone https://github.com/elysia-5201/asset-vault.git
cd asset-vault

# 1. 安装前端依赖并构建 Web 产物 (apps/web/dist)
npm install
npm run build:web

# 2. 编译 Release 桌面版 (Tauri 2 + 内嵌 Rust axum 后端)
cargo build --release -p asset-vault-desktop
```

构建产物位于 `target/release/asset-vault-desktop.exe`。将其与 `apps/web/dist`（重命名为同级 `web-dist/`）放在同一目录下即可直接作为便携版运行，数据默认保存在同级或上一级 `data/` 目录（可通过 `ASSETVAULT_DATA` 环境变量指定）。

### 仅运行 Rust 后端服务（Web 模式）

```bash
npm run build:web
cargo run --release -p av-server
```

启动后访问 [http://127.0.0.1:7317](http://127.0.0.1:7317)。

---

## 开发命令与项目结构

```bash
npm run dev:web                  # 前端 Vite 热重载开发
npm run typecheck                # 全仓 TypeScript 类型检查
npm run test:web                 # 运行前端与三语 i18n 守门测试（100 项）
npm run build:web                # 构建前端生产包（按路由与语言懒加载拆包）
cargo test --workspace           # 运行 Rust 单元测试 + 临时库端到端集成测试
npm run release:tauri            # 一键全量校验、编译并打包便携版 zip（dist-release/）
```

```text
asset-vault/
├─ crates/
│  ├─ av-core/           # 路径归一化、搜索词法、中日英同义词、AI 翻译、WebP/图像、BOOTH/代理、统一压缩包引擎、分类体系
│  ├─ av-db/             # rusqlite + r2d2 连接池、SQLite+FTS5 Schema 与幂等迁移/分类播种
│  └─ av-server/         # axum 0.8 HTTP 后端（domain_a~d 全部接口）、Tokio 后台作业与搜索索引器、端到端集成测试
├─ apps/
│  ├─ tauri/             # Tauri 2 桌面外壳、托盘/自启/协议/原生拖拽/窗口状态管理
│  ├─ web/               # React 19 + Vite 8 前端界面、改模工作台与 AI 助手面板
│  └─ booth-extension/   # Chrome / Edge BOOTH 商品收录伴侣插件
├─ packages/
│  └─ core/              # 前端共享类型契约与工具模块
├─ config/               # 默认配置与种子数据
└─ docs/                 # 架构设计、API 契约与各模块说明文档
```

> **版本回退说明**：迁移至 Tauri 2 + Rust 前的冻结 Electron 基线已通过 Git 标签 [`v0.7.2-electron-stable`](https://github.com/elysia-5201/asset-vault/releases/tag/v0.7.2-electron-stable) 留档保留。

---

## 文档导航

- [Search 2.0](docs/search-2.0.md) — 多语种搜索语法、索引维护与性能基准
- [Avatar 素材工作台](docs/avatar-workbench.md) — 适配证据与 Unity 导入流水线
- [分类体系](docs/categories-v3.md) — 分类层级、规则建议与批量整理
- [扫描预览](docs/scan-preview.md) — 就地扫描变更检测与安全应用流程
- [HTTP API 契约](docs/api.md) — 本地服务端全部接口说明

---

## 反馈与许可

欢迎通过 [GitHub Issues](https://github.com/elysia-5201/asset-vault/issues) 提交建议或反馈问题。提交截图或日志时请注意遮盖私人素材路径。

本项目基于 [MIT 许可证](LICENSE) 开源。
