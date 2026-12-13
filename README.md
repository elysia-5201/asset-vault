# AssetVault

> 面向 **BOOTH / Unity / VRChat** 创作者的本地离线优先素材库与改模工作台。  
> 默认就地索引，**不搬动、不改写你的原始素材文件**。

![Version](https://img.shields.io/badge/version-0.7.2-5e9eff?style=flat-square)
![Node.js](https://img.shields.io/badge/Node.js-22%2B-3cd080?style=flat-square)
![TypeScript](https://img.shields.io/badge/TypeScript-5.9-3178c6?style=flat-square)
![Electron](https://img.shields.io/badge/Electron-38-8c7aff?style=flat-square)
![License](https://img.shields.io/badge/license-MIT-b18aff?style=flat-square)

![AssetVault 素材网格与 Avatar 筛选](docs/images/grid.webp)

---

## 核心功能

### 🗂 收录、画廊与高清浏览
- **就地扫描与安全预览**：登记本地素材根目录，扫描变更先预览再入库；也支持直接拖拽压缩包或粘贴 BOOTH 商品链接自动补全元数据与图集。
- **高清大图画廊灯箱**：卡片悬停一键「看图」或点击详情封面/图集全屏浏览原图，支持 `← / →` 切图、滚轮/双击缩放（50%–400%）、放大拖拽平移与底部缩略图胶片条。
- **双主题与虚拟滚动**：支持深色（靛蓝暮紫磨砂质感）与浅色（Paper Studio）一键切换，大库采用虚拟滚动渲染，数千条素材依旧丝滑。

### 🔍 Search 2.0 搜索与批量整理
- **多语种统一检索**：支持中日英关键词、BOOTH 商品号、Avatar 别名（如 `@Manuka`）、标签、作者及包内文件名搜索；内置按属性分面探索、首页搜索与历史/收藏记录。
- **多选批量整理**：一键进入批量整理模式，批量设置分类、增删标签，或**批量加入指定 Avatar 的搭配清单**（支持现场新建清单），关键批量操作均支持原子撤销。

### 📦 压缩包直览、大文件拖出与一键解压
- **免解压浏览全格式**：支持 ZIP、7z、RAR（含嵌套压缩包）以及 `.unitypackage` 目录树浏览，内置图片与文本/YAML 在线预览。
- **流式大文件拖入 Unity**：桌面版支持直接按住包内文件（最高 **4 GiB** 流式直写临时区）拖进 Unity Project 窗口，原压缩包纹丝不动。
- **一键解压到临时目录并打开**：在压缩包目录树中可对**整包、单个文件夹或内层压缩包**一键解压到临时目录并自动弹出资源管理器，改贴图时直接把 PSD + 参考图拉进 Photoshop / Substance。

### 🧩 Avatar 搭配清单与 Unity 工具箱
- **紧凑一体式搭配清单（Loadouts）**：按 Avatar 维护多套穿搭方案，支持智能去前缀搜索选包与版本锁定、核对本地素材齐备度，一键送入 **Avatar 素材工作台** 批量导入 Unity。
- **Unity 工具箱**：
  - **查选中项**：反查 Unity 当前选中物体对应的库内原始素材与包内路径。
  - **工程素材清单**：按 GUID 追踪工程内已安装文件、定位 Unity 资源、检查依赖关系与复现工程清单。
  - **工程时间机器**：为 Unity 工程创建命名快照、以 **Git 风格加减红绿 + 行内字符高亮 Diff** 对比文本/YAML 改动（支持统一视图与左右分栏），并在恢复前自动留存备份快照。
  - **Avatar 诊断 & 导入历史**：检测工程 Avatar 状态，只读回溯过往 Unity 导入执行记录。
- **库维护中心**：集成素材库体检、整理待办、安全清理、库级查重、BOOTH 更新中心、搜索索引管理、撤销记录、素材库根目录迁移与本地一致性备份恢复。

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
- **Node.js 22 或更新版本**（Windows 推荐 Node.js 22 / 24 LTS）

### Web 本地运行

```bash
git clone https://github.com/elysia-5201/asset-vault.git
cd asset-vault
npm install
npm run build:web
npm start
```

启动后访问 [http://127.0.0.1:7317](http://127.0.0.1:7317)，在右上角「更多工具 → 设置」中添加素材根目录，或展开右侧「导入 / 作业」拖入压缩包 / 粘贴 BOOTH 链接即可开始使用。

### 桌面版开发与构建

```bash
# 本地启动 Electron 桌面版（热调试）
npm run desktop:dev

# 构建 Windows 便携版（产物在 dist-desktop/win-unpacked/AssetVault.exe）
npm run desktop:dist

# macOS / Linux 构建
npm run desktop:dist:mac
npm run desktop:dist:linux
```

> **便携版安全就地更新**：若已有正在使用的便携版实例（数据在独立 `data/` 目录），可在关闭 `AssetVault.exe` 后使用原子更新脚本增量替换代码并自动留存最近 5 份回滚备份：
> ```bash
> node scripts/portable-desktop.mjs update "<便携版目录>\dist-desktop\win-unpacked"
> ```

---

## 开发命令与项目结构

```bash
npm run dev:server   # 后端热重载 (Fastify + SQLite)
npm run dev:web      # 前端开发服务 (Vite)
npm run typecheck    # 全仓 TypeScript 类型检查
npm test             # 运行自动化测试套件
node scripts/verify-build.mjs --strict  # 桌面打包一致性严格校验
```

```text
asset-vault/
├─ apps/
│  ├─ server/        # Fastify 5 后端、SQLite 数据层、搜索索引、压缩包与 Unity 服务
│  ├─ web/           # React 19 + Vite 8 前端界面与交互组件
│  └─ desktop/       # Electron 38 桌面外壳、安全 preload 桥与打包脚本
├─ packages/
│  └─ core/          # 共享契约、ZIP/7z/RAR 解析、分类规则、搜索词法与查询引擎
├─ scripts/          # 启动、构建校验、便携版原子更新及 acceptance / bench / win 工具
├─ config/           # 默认 Avatar 种子与分类配置
├─ docs/             # 架构设计、API 契约与各模块说明文档
└─ test/             # 单元测试与端到端路由/桌面桥/发布脚本测试
```

---

## 文档导航

- [Search 2.0](docs/search-2.0.md) — 多语种搜索语法、索引维护与性能基准
- [Avatar 素材工作台](docs/avatar-workbench.md) — 适配证据与 Unity 导入流水线
- [分类体系 v3](docs/categories-v3.md) — 分类层级、规则建议与批量整理
- [扫描预览](docs/scan-preview.md) — 就地扫描变更检测与安全应用流程
- [桌面构建与发布](docs/desktop-release.md) — 便携版打包、校验与增量更新策略
- [HTTP API 契约](docs/api.md) — 本地服务端全部接口说明

---

## 反馈与许可

欢迎通过 [GitHub Issues](https://github.com/elysia-5201/asset-vault/issues) 提交建议或反馈问题。提交截图或日志时请注意遮盖私人素材路径。

本项目基于 [MIT 许可证](LICENSE) 开源。
