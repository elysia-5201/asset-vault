# AssetVault BOOTH 扩展 (v1.2.0)

在 `chrome://extensions` 或 `edge://extensions` 中开启开发者模式，加载已解压的扩展目录 `apps/booth-extension`。保持本机 AssetVault 运行后刷新 BOOTH 商品页即可使用。

## 连接状态指示

- 浏览器工具栏扩展图标显示实时状态角标：`ON`（绿色，已连接）、`OFF`（红色，未连接）、`…`（蓝色，检测中），悬停可查看端口与库内素材统计。
- 点击扩展图标打开 **AssetVault BOOTH 状态** 弹窗，可查看本机地址与库内数量，并支持 **重新检测** 与 **打开 AssetVault**。
- BOOTH 页面右下角显示可折叠的 **AssetVault 已连接 / AssetVault 未连接 · 重试 / AssetVault 连接中…** 状态胶囊，点击可重新检测或展开。

## BOOTH 商品页状态与操作

- 商品卡片与详情页会标注入库状态：**已导入 AssetVault**（已有本地文件）、**已入库 AssetVault · 无本地文件** 或 **AssetVault 暂不可连接**。
- 若商品已在库中，点击 **在 AssetVault 中打开商品** 即可跳转到对应条目详情页。
- 若商品未入库，点击 **添加到 AssetVault 收件箱** 仅创建收件箱记录（不会下载商品文件）。

扩展仅接受 HTTPS `booth.pm` 商品链接与纯数字商品编号，仅访问本机回环端口（`127.0.0.1:7317–7321`），且 inbox/open 接口要求 Chrome/Edge 扩展来源、回环地址与协议头，自动拒绝无效编号与重复条目，不加载任何远程脚本或资源。
