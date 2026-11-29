# 桌面构建与更新

应用的「设置 → 应用版本」显示版本、构建时间、源码提交、未提交改动状态和服务包 SHA-256。命令行可以通过 `GET /api/health` 的 `build` 字段读取相同的构建记录。

## Windows 便携版

适用于已有 `AssetVault.exe` 和 `resources/app` 的 Windows 便携安装。有新的 Electron、Node 原生依赖或配置文件时，使用 `npm run desktop:dist` 制作完整桌面包。

1. 在源码目录运行 `node scripts/portable-desktop.mjs stage D:/builds/asset-vault --label library-update`。命令输出新程序文件目录 `stage` 和构建记录。
2. 运行 `node scripts/portable-desktop.mjs inspect D:/installed/asset-vault`，取得当前服务包的 `serverSha256`。
3. 退出 AssetVault，再运行 `node scripts/portable-desktop.mjs apply INSTALL STAGE --expect-server SHA256`。把三个占位符换成安装目录、第一步返回的目录和第二步返回的校验值。命令会验证暂存文件、备份当前程序文件并输出备份目录。
4. 重新打开 AssetVault，在设置里核对应用版本和更新批次。

本机可在退出应用后一次完成构建和安装。运行 `node scripts/portable-desktop.mjs update INSTALL --expect-server SHA256 --label library-update`，命令结束时会清理本次生成的暂存包。安装时会清除上次遗留的网页构建文件，回滚所需的文件记录在更新备份中。

回退时先退出 AssetVault，再运行 `node scripts/portable-desktop.mjs revert INSTALL RELEASE_ID`。`RELEASE_ID` 是更新命令返回的备份目录名，例如 `release-9rT1s4`。程序文件的备份位于安装目录下的 `.assetvault-code-backups`。更新与回退涉及程序文件。升级前若涉及数据库迁移，请在设置的备份管理中建立数据库备份。

## 构建与验证

| 系统 | 打包命令 | 输出 |
| --- | --- | --- |
| Windows | `npm run desktop:dist` | 便携目录 |
| macOS | `npm run desktop:dist:mac` | 应用 ZIP |
| Linux | `npm run desktop:dist:linux` | AppImage |

`Verify desktop` 工作流在这三个系统上运行类型检查、自动测试、前后端构建和服务包完整性校验。手动运行还会执行各系统的桌面打包。macOS 与 Linux 需要在各自系统上验证应用启动、原生模块和外部 Unity 流程。
