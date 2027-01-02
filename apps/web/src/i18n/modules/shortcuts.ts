import { createModuleTranslator } from "../module-helper";

export const {
  messages: shortcutsMessages,
  tm: tShortcuts,
  useModuleT: useShortcutsT,
} = createModuleTranslator({
  "shortcuts.title": {
    "zh-CN": "快捷键与操作速查",
    "en-US": "Keyboard Shortcuts & Gestures",
    "ja-JP": "ショートカットと操作一覧",
  },
  "shortcuts.subtitle": {
    "zh-CN": "按 ? 或 Ctrl + / 随时打开此面板",
    "en-US": "Press ? or Ctrl + / anytime to open this panel",
    "ja-JP": "? または Ctrl + / でいつでも開けます",
  },
  "shortcuts.close": {
    "zh-CN": "关闭",
    "en-US": "Close",
    "ja-JP": "閉じる",
  },
  "shortcuts.footerHint": {
    "zh-CN": "macOS 上可将 Ctrl 替换为 ⌘ Command。",
    "en-US": "On macOS, substitute ⌘ Command for Ctrl.",
    "ja-JP": "macOS では Ctrl を ⌘ Command に読み替えてください。",
  },
  "shortcuts.section.global": {
    "zh-CN": "全局操作",
    "en-US": "Global",
    "ja-JP": "グローバル",
  },
  "shortcuts.section.detail": {
    "zh-CN": "图库与详情",
    "en-US": "Gallery & Detail",
    "ja-JP": "ギャラリーと詳細",
  },
  "shortcuts.section.modding": {
    "zh-CN": "改模工作区",
    "en-US": "Modding Mode",
    "ja-JP": "改変ワークスペース",
  },
  "shortcuts.global.search": {
    "zh-CN": "聚焦搜索框",
    "en-US": "Focus search bar",
    "ja-JP": "検索ボックスにフォーカス",
  },
  "shortcuts.global.help": {
    "zh-CN": "打开快捷键速查表",
    "en-US": "Open shortcuts cheat-sheet",
    "ja-JP": "ショートカット一覧を開く",
  },
  "shortcuts.global.esc": {
    "zh-CN": "逐层关闭最上层浮层或弹窗",
    "en-US": "Close top overlay layer by layer",
    "ja-JP": "最前面のオーバーレイを順に閉じる",
  },
  "shortcuts.global.undo": {
    "zh-CN": "逐步撤销上一步素材库操作（输入框内保持原生文字撤销）",
    "en-US": "Step-undo last library action (native text undo in inputs)",
    "ja-JP": "ライブラリの直前の操作を段階的に元に戻す（入力欄では標準動作）",
  },
  "shortcuts.global.redo": {
    "zh-CN": "逐步重做已撤销的素材库操作",
    "en-US": "Step-redo undone library action",
    "ja-JP": "取り消したライブラリ操作を段階的にやり直す",
  },
  "shortcuts.or": {
    "zh-CN": "或",
    "en-US": "or",
    "ja-JP": "または",
  },
  "shortcuts.detail.prevNext": {
    "zh-CN": "切换上一项 / 下一项素材或图片",
    "en-US": "Previous / Next item or image",
    "ja-JP": "前 / 次のアイテムや画像へ移動",
  },
  "shortcuts.detail.saveNotes": {
    "zh-CN": "保存素材备注",
    "en-US": "Save item notes",
    "ja-JP": "アイテムのメモを保存",
  },
  "shortcuts.detail.zoom": {
    "zh-CN": "灯箱图片放大 / 缩小 / 重置缩放",
    "en-US": "Zoom in / out / reset in lightbox",
    "ja-JP": "ライトボックスで拡大 / 縮小 / リセット",
  },
  "shortcuts.modding.dragCard.key": {
    "zh-CN": "拖拽左侧卡片",
    "en-US": "Drag left card",
    "ja-JP": "左カードをドラッグ",
  },
  "shortcuts.modding.dragCard": {
    "zh-CN": "拖入右侧「快速查看 / 工作台 / AI 助手」标签或面板",
    "en-US": "Drop onto Quick Inspect / Workbench / AI Assistant",
    "ja-JP": "右の「クイック確認 / ワークベンチ / AI アシスタント」へドロップ",
  },
  "shortcuts.modding.dragTab.key": {
    "zh-CN": "拖拽右侧标签",
    "en-US": "Drag right tab",
    "ja-JP": "右タブをドラッグ",
  },
  "shortcuts.modding.dragTab": {
    "zh-CN": "自定义调整右侧工具标签顺序",
    "en-US": "Reorder right-hand workspace tabs",
    "ja-JP": "右パネルのタブ順序を並べ替え",
  },
  "shortcuts.modding.dragSplit.key": {
    "zh-CN": "拖拽中间分隔条",
    "en-US": "Drag center divider",
    "ja-JP": "中央スプリッターをドラッグ",
  },
  "shortcuts.modding.dragSplit": {
    "zh-CN": "调整左右分栏比例（双击重置）",
    "en-US": "Resize split panes (double-click to reset)",
    "ja-JP": "左右ペインの比率を調整（ダブルクリックでリセット）",
  },
  "shortcuts.modding.chatEnter": {
    "zh-CN": "AI 对话中发送消息 / 换行",
    "en-US": "Send message / insert newline in AI chat",
    "ja-JP": "AI チャットで送信 / 改行",
  },
  "shortcuts.modding.chatImage.key": {
    "zh-CN": "粘贴 / 拖入截图",
    "en-US": "Paste / Drop image",
    "ja-JP": "画像を貼り付け / ドロップ",
  },
  "shortcuts.modding.chatImage": {
    "zh-CN": "直接向 AI 对话附加截图进行分析",
    "en-US": "Attach screenshots directly to AI chat",
    "ja-JP": "スクリーンショットを AI チャットへ直接添付",
  },
});
