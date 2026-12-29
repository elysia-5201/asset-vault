# AssetVault

[中文](README.md) | [English](README.en.md) | **日本語**

> **BOOTH / Unity / VRChat** クリエイター向けのローカル優先・オフライン対応アセット管理ライブラリ、デュアルスクリーン改変ワークスペース＆AI 改変アシスタント。  
> **Tauri 2 + Rust (axum 0.8) + React 19** で構築され、超軽量・単一実行ファイルでポータブル動作。デフォルトでは元のアセットファイルを移動・改変せず、そのまま安全にインデックス化します。

![Version](https://img.shields.io/badge/version-0.9.0-5e9eff?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-1.85%2B-f74c00?style=flat-square)
![Tauri](https://img.shields.io/badge/Tauri-2-24c8db?style=flat-square)
![React](https://img.shields.io/badge/React-19-61dafb?style=flat-square)
![License](https://img.shields.io/badge/license-MIT-b18aff?style=flat-square)

![AssetVault アセット一覧とアバター絞り込み](docs/images/grid.webp)

---

## 主な機能

### 🗂 登録・ギャラリー・自動分類＆BOOTH 連携
- **ローカルインポート・フォルダ自動監視＆安全なコピー**：アーカイブやファイルのドラッグ＆ドロップ、フォルダ選択、ライブラリルートスキャンに対応。「元の場所のまま登録」と「指定フォルダへコピー」（前回のインポート方式と保存先を記憶、ストリーミングコピー＋SHA-256 検証＋元の `mtime` 保持＋同名衝突保護）を選べます。さらに Rust `notify` ベースの監視デーモンにより、ダウンロード完了後の自動重複排除・キュー投入・トースト通知に対応。
- **BOOTH 自動補完＆3言語対応 Chrome/Edge 拡張機能（v1.3.0）**：BOOTH 商品 URL の貼り付けや専用ブラウザ拡張機能（`apps/booth-extension`、`_locales/{zh_CN,en,ja}` によるブラウザ言語自動追従）から、商品説明・タグ・価格・高解像度カバー／ギャラリー画像を自動取得。`booth-library-manager://` プロトコル連携にも対応。
- **自動カテゴリ分類＆別名対応アバター自動マッチング**：v4 カテゴリ体系（16 大分類 / 107 ノード）のルールエンジンと、6 ソース対応のアバター別名マッチャー（中・日・英名称、カタカナ／ひらがな正規化、単語境界判定）を搭載。手動設定したカテゴリは厳格に保護されます。
- **高解像度ライトボックス**：カードホバーでのワンクリック閲覧や全画面拡大・移動（50%–400%）、キーボード切り替え、サムネイル帯、相対パスによるポータブル画像保存に対応。

### 🛠️ デュアルスクリーン改変モード＆内蔵 AI 改変アシスタント
- **改変ワークスペース（Modding Mode）**：左右の分割幅をドラッグ調整可能、右側タブもドラッグで自由に並び替え可能。左ペインのアセットカードを「クイックプレビュー」「導入ワークベンチ」「AI アシスタント」へ直接ドラッグできます。
- **内蔵 AI 改変アシスタント（Modding AI Agent）＆標準 MCP サーバー（`/api/mcp`）**：
  - **プロジェクト別会話管理＆クイック切替**：接続中の Unity プロジェクトに応じて履歴を自動切替。AI 自動命名、回答コピー、安全な再生成、ヘッダーからのプロバイダー／モデル即時切替、および常時反映される「自分の改変プリファレンス」設定に対応。
  - **18 種の VRChat 改変専用ツール＆8 種の自動起動スキル**：`read_item_readme`（アーカイブ内 `Readme.txt`/`説明書` の直接読込）、`inspect_unity_blendshapes`、`inspect_unity_materials`、`inspect_unity_physbones`、`inspect_unity_hierarchy`、`audit_avatar_setup`（FX Write Defaults・256-bit パラメータ・リンク切れアニメーション監査）、`capture_unity_viewport`（Unity 視口撮影による視覚チェック）や安全な Modular Avatar 設定ツールを搭載。さらに標準 JSON-RPC 2.0 `POST /api/mcp` として Claude Code / Cursor / Codex からも利用可能。
  - **AI 書き込み前の自動タイムマシンスナップショット**：AI が Unity を変更する前に自動で差分スナップショットを保存し、タイムマシン上で「すべて / 手動スナップショット / AI スナップショット」として分離管理。
  - **マルチプロバイダー API・マルチモーダル＆コンテキスト管理**：DeepSeek / OpenAI / Anthropic / Gemini / Qwen / 智譜 GLM / Kimi / Doubao / OpenRouter 等に対応（Windows DPAPI で暗号化保存）。アセットカード添付・スクリーンショット貼付・使用率 80% 以上の圧縮通知に対応。
- **統合 Unity コンパニオンツール**：
  - **導入ワークベンチ**：アバター対応根拠とパッケージ方針を確認し、`.unitypackage` 導入プランを作成して Unity MCP 経由で安全にインポート・検証。
  - **コーデリスト（Loadouts）**：アバターごとの着せ替えセット管理、バージョン固定、プロジェクト導入状況チェック、および Unity シーン上のアバターからの逆抽出に対応。
  - **選択オブジェクト逆引き**：Unity 内で複数選択したファイル・フォルダ・Hierarchy の Prefab から元のライブラリ内アセットとアーカイブ内パスを即座に特定。
  - **アバターヘルス診断＆VRChat SDK ローカルビルド計測**：Unity 上のアバターから 13 項目の性能指標・Expression 上限・29 種の診断項目を解析（ワンクリックで Unity 内の該当オブジェクトへフォーカス）し、Unity MCP 経由で VRChat SDK のローカルビルドを実行してダウンロード／非圧縮サイズを計測できます。
  - **プロジェクトタイムマシン**：Unity プロジェクトの名前付きスナップショットを作成し、変更行周辺のみを赤緑ハイライト表示する Diff 確認と安全な復元（復元前自動バックアップ付き）に対応。

### 🔍 完全な日中英多言語 UI・横断検索・AI 翻訳
- **フル 3 言語 i18n / L10n 対応**：メイン画面、全サブパネル・設定ダイアログ、内蔵 107 カテゴリ、Tauri ネイティブトレイメニュー＆OS ファイルダイアログ、BOOTH ブラウザ拡張機能のすべてが 日本語 / 简体中文 / English に対応（設定から即時切替・ロケール遅延読み込み対応）。
- **Search 2.0 ＋ 中日英同義語展開**：VRChat／BOOTH 頻出用語の同義語辞書を内蔵（カスタム登録可）し、日本語・中国語・英語を横断して検索可能。`@Avatar` 別名検索、BOOTH ID 検索、ファセット絞り込みに対応。
- **翻訳先言語の一括設定**：設定画面で翻訳先言語（UI 言語に追従 / 日本語 / English / 简体中文 / 繁體中文 / 한국어）を一括指定し、商品タイトル・説明文やアーカイブ内テキスト／Readme をワンクリック翻訳（キャッシュ対応）。
- **一括整理＆アトミック取り消し（Undo）**：カテゴリ・タグ・コーデリストの一括操作と、整合性検証付きのアトミック Undo に対応。

### 📦 解凍不要のアーカイブ閲覧・Unity へ直接ドラッグ＆ワンクリック展開
- **主要形式を標準サポート**：`bsdtar (libarchive)` により `.zip` / `.7z` / `.rar`（入れ子アーカイブ含む）および `.unitypackage` のツリー閲覧と画像・テキスト／YAML プレビューに対応。
- **Unity へドラッグ＆一時展開**：アーカイブ内のファイルをそのまま Unity の Project ウィンドウへドラッグ導入でき、丸ごとまたはフォルダ単位の一時展開＆エクスプローラー表示もワンクリックで行えます。

### 🛡️ ライブラリ保守センター＆軽量デスクトップ体験
- **全自動ライブラリ移行**：ライブラリ丸ごとを別ドライブへストリーミングコピーし、全ファイルを独立読み戻し SHA-256 検証＋タイムスタンプ保持のまま安全にパスを再紐付け。
- **安全な重複クリーンアップ＆整合性バックアップ**：重複削除前に残す側（keeper）のファイル実体とハッシュをディスク上で再検証。バックアップ世代管理と、次回起動時に SQLite を開く前に自動で差し替える復元ランナー（`apply_pending_restore`、`pre-restore-*` 退避付き）を搭載。
- **デスクトップ最適化**：自動起動、トレイ最小化起動、閉じた際に WebView を解放してトレイ常駐（トレイ常駐時約 **39.5 MB** Private、バックエンド単体約 **16 MB** WS）、Windows / OpenClash システムプロキシ自動認識＆ホットリロード、ウィンドウ位置サイズ記憶、軽量モード、システムテーマ連動。

---

## 主なショートカット

| ショートカット | 対象範囲 | 動作 |
| :--- | :--- | :--- |
| `Ctrl + K` | グローバル | 検索バーにフォーカス |
| `←` / `→` | アセット詳細 / ライトボックス | 前後のアセット、または前後の高解像度画像へ移動 |
| `Ctrl + S` | アセットメモ | 現在のメモを保存 |
| `+` / `-` / `0` | ライトボックス | 拡大・縮小・倍率リセット |
| `Esc` | オーバーレイ全般 | 最前面のモーダル／ドロワーから順に閉じる |

---

## クイックスタート

### 動作・ビルド環境
- **Rust ツールチェーン**（`rustc` / `cargo`、1.85+ 推奨）
- **Node.js 22+**（React フロントエンドのビルド用）
- Windows 10/11（標準付属の `tar.exe` / `bsdtar` による `.zip`/`.7z`/`.rar` 解析、WebView2 ランタイム）

### フロントエンド＆デスクトップ版のビルド

```bash
git clone https://github.com/elysia-5201/asset-vault.git
cd asset-vault

# 1. フロントエンド依存のインストール＆Web ビルド (apps/web/dist)
npm install
npm run build:web

# 2. Release デスクトップ版のビルド (Tauri 2 + 内蔵 Rust axum バックエンド)
cargo build --release -p asset-vault-desktop
```

ビルド成果物は `target/release/asset-vault-desktop.exe` に出力されます。`apps/web/dist` を同階層の `web-dist/` として配置すればそのままポータブル版として動作し、データは同階層または親階層の `data/` に保存されます（`ASSETVAULT_DATA` 環境変数で変更可能）。

### Rust バックエンドのみ起動（Web モード）

```bash
npm run build:web
cargo run --release -p av-server
```

起動後、ブラウザで [http://127.0.0.1:7317](http://127.0.0.1:7317) にアクセスします。

---

## 開発コマンド＆ディレクトリ構成

```bash
npm run dev:web                  # Vite フロントエンド開発サーバー
npm run typecheck                # TypeScript 型チェック
npm run test:web                 # フロントエンド＆3言語 i18n ガードテスト（100件）
npm run build:web                # フロントエンド本番ビルド（遅延読み込みチャンク分割）
cargo test --workspace           # Rust 単体テスト＋一時 DB 結合テスト
npm run release:tauri            # 一括検証・ビルド・ポータブル zip 出力（dist-release/）
```

```text
asset-vault/
├─ crates/
│  ├─ av-core/           # パス正規化、検索字句解析、中日英同義語、AI 翻訳、WebP/画像、BOOTH/プロキシ、アーカイブエンジン、分類定義
│  ├─ av-db/             # rusqlite + r2d2 プール、SQLite+FTS5 スキーマ＆冪等マイグレーション／初期分類シード
│  └─ av-server/         # axum 0.8 HTTP API (domain_a~d)、Tokio バックグラウンドワーカー、一時 DB E2E テスト
├─ apps/
│  ├─ tauri/             # Tauri 2 デスクトップシェル（トレイ、自動起動、プロトコル、ネイティブドラッグ、ウィンドウ記憶）
│  ├─ web/               # React 19 + Vite 8 UI、改変ワークスペース＆AI アシスタント
│  └─ booth-extension/   # Chrome / Edge 向け BOOTH 連携拡張機能
├─ packages/
│  └─ core/              # フロントエンド共有型定義＆ユーティリティ
├─ config/               # デフォルト設定＆シードデータ
└─ docs/                 # アーキテクチャ設計・API 仕様・各機能ドキュメント
```

> **ロールバック用ベースライン**：Tauri 2 + Rust 移行前の安定版 Electron 構成は Git タグ [`v0.7.2-electron-stable`](https://github.com/elysia-5201/asset-vault/releases/tag/v0.7.2-electron-stable) として保存されています。

---

## ドキュメント

- [Search 2.0](docs/search-2.0.md) — 多言語検索構文・インデックス保守・ベンチマーク
- [アバター導入ワークベンチ](docs/avatar-workbench.md) — 対応根拠と Unity 導入パイプライン
- [カテゴリ体系](docs/categories-v3.md) — 分類階層・自動分類ルール・一括整理
- [スキャンプレビュー](docs/scan-preview.md) — 変更検出と安全な適用フロー
- [HTTP API 仕様](docs/api.md) — ローカルサーバー全エンドポイント仕様

---

## フィードバック＆ライセンス

不具合報告や機能要望は [GitHub Issues](https://github.com/elysia-5201/asset-vault/issues) までお寄せください（スクリーンショットやログに個人のローカルパスが含まれないようご注意ください）。

本プロジェクトは [MIT ライセンス](LICENSE) のもとで公開されています。
