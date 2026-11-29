# AssetVault BOOTH 状态提示

这是一个本地解压加载的 Chrome / Edge Manifest V3 扩展。它在 BOOTH 商品页以及页面上可见的商品卡片旁显示 AssetVault 状态，不会自动收藏或下载商品。

## 安装

1. 启动已更新的 AssetVault 桌面版。
2. 在 Chrome 打开 `chrome://extensions`，或在 Edge 打开 `edge://extensions`。
3. 打开“开发者模式”，选择“加载已解压的扩展程序”。
4. 解压安装包，选择包含 `manifest.json` 的目录。使用项目源码时选择 `apps/booth-extension`。
5. 刷新已打开的 BOOTH 页面。

已安装的扩展更新文件后，在扩展管理页点击该扩展的「重新加载」，然后刷新 BOOTH 页面。

商品已关联可用的本地文件时显示「已导入 AssetVault」。库里已有商品记录但没有可用文件时显示「已入库 AssetVault · 无本地文件」。桌面端未连接时，商品详情页显示连接状态。

近期浏览的缩略图用小角标表示状态。绿色「✓」表示已导入，黄色「库」表示已入库但没有可用文件。

仅处理 HTTPS 的 `booth.pm` / `*.booth.pm` 商品路径，并将最多 100 个正整数商品 ID 一次发送到本机状态接口。扩展不访问第三方服务，也不包含远程脚本或资源。
