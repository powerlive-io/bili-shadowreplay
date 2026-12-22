---
title: "桌面应用内更新"
---


关于页在启动时读取 GitHub 最新正式 Release 的 `latest.json`。如果有适配当前系统和架构的新版本，页面会显示「更新至」按钮。更新会中断录制和任务，请先结束这些操作再点击按钮。应用会依次下载更新、验证签名、安装并自动重启。下载或安装失败可以重试；如果只有重启失败，单独重试重启即可。

Windows CPU 与 CUDA 使用不同的更新目标，不会相互覆盖。Linux 应用内更新适用于 AppImage；deb/rpm 和 Docker/Web 部署仍通过原有方式升级。

## 差分更新

macOS（Apple Silicon、Intel）和 Windows（CPU、CUDA 的当前用户 NSIS 安装）优先使用 HDiffPatch。首次升级到包含差分更新器的版本仍需下载一次全量包。Linux、Windows MSI、提权运行及不适合差分的安装继续使用 Tauri 的全量更新。

每个正式版本只为上一个已发布的正式版生成一份补丁。例如从 A 升到 C，客户端依次下载并应用 A → B、B → C，不会安装或启动 B。进度条显示整条链的下载量。只在最终版本验证通过后替换程序并重启一次。不会按版本号猜测下一个版本，也不要求版本号连续。

以下情况会自动改用全量安装包：没有完整的补丁链、合计下载量不小于全量包、安装目录内容与正式版不同、补丁下载或校验失败、临时空间或权限不足。可能先下载了部分补丁再重新开始下载全量包。请为临时还原预留空间：长链最多需要同时暂存两个相邻版本的**解压后**目录和一份补丁。

- macOS：在原应用旁还原完整 `.app`，验证应用标识、Team ID、代码签名及库校验要求后原子交换目录。不在客户端重新签名或公证。
- Windows：仅在安装文件列表不变时生成补丁。内置 PowerShell 脚本核对当前用户的 NSIS 注册信息，等待应用退出后备份并替换托管文件、更新 `DisplayVersion` 并重新启动。保留 `uninstall.exe`。交接后的错误由脚本回滚，不再并行启动全量安装器；如果回滚不完整，保留安装目录旁 `.bsr-update-*` 内的备份，需手动修复。

## 首次配置发布签名

已生成的私钥保存在本机项目目录的 `.updater/bili-shadowreplay.key`，该目录被 Git 忽略，权限仅限当前用户。对应公钥已写入 `src-tauri/tauri.conf.json`。

1. 将私钥文件的完整内容存入 GitHub 仓库的 Actions Secret `TAURI_SIGNING_PRIVATE_KEY`。不要将私钥提交到仓库、写入日志或发布到 Release。
2. 当前私钥未设密码，`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 可留空。若替换成有密码的密钥，将密码保存为同名 Secret。
3. 备份私钥。以后所有版本都必须用同一把私钥签名，否则已安装的客户端无法验证更新。

只有在尚未发布使用该公钥的客户端时，维护者才能重新初始化密钥。运行 `yarn tauri signer generate -w .updater/bili-shadowreplay.key`，将生成的 `.pub` 文件的完整内容写入 `plugins.updater.pubkey`，并同步更新 Secret。

本地打包也需要提供签名环境变量：

```bash
export TAURI_SIGNING_PRIVATE_KEY="$PWD/.updater/bili-shadowreplay.key"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=""
yarn tauri build
```

### macOS：Developer ID 签名与 Apple 公证

Intel 和 Apple Silicon 发布任务还需要以下 Actions Secrets。这些凭据用于 Gatekeeper 验证，不能替代更新器的 `TAURI_SIGNING_PRIVATE_KEY`。组织级 Secret 建议只授权发布仓库。

| Secret | 内容 |
| --- | --- |
| `APPLE_CERTIFICATE` | 从钥匙串导出的 Developer ID Application 证书和私钥（`.p12`）的 Base64 |
| `APPLE_CERTIFICATE_PASSWORD` | 导出 `.p12` 时设置的密码 |
| `APPLE_SIGNING_IDENTITY` | `security find-identity -v -p codesigning` 中完整的 `Developer ID Application: 名称 (TEAMID)` |
| `APPLE_ID` | 用于公证的 Apple 账号邮箱 |
| `APPLE_PASSWORD` | 该账号的 App 专用密码，不是登录密码 |
| `APPLE_TEAM_ID` | 证书所属开发团队的 Team ID |

发布时 runner 将证书导入临时钥匙串，使用同一身份签署内置动态库和应用。Tauri 提交应用公证并装订票据后，工作流会检查主程序和每个内置动态库是否属于预期的 Team ID、是否保留库校验，并验证票据和 Gatekeeper 评估结果。

本地未指定身份时使用 ad-hoc 签名。它没有 Team ID，因此打包钩子只为这种本机测试包增加库校验例外；Hardened Runtime 仍然开启。Developer ID 构建使用原始发布权限，不继承该例外。不要将 ad-hoc 包作为正式安装包分发。

## 发布流程

Release workflow 为五个平台生成签名安装包和独立 manifest，再统一合并 `latest.json` 上传到 Release 草稿。所有平台成功后才会生成完整更新索引，避免并发覆盖或将 CPU 用户升级为 CUDA 包。检查草稿中的安装包、`.sig` 与 `latest.json` 后发布正式 Release，客户端即可检测。

完整正式版构建还会执行以下步骤：

1. `scripts/setup-hdiffpatch.mjs` 校验固定版本工具的 SHA-256。只随应用分发 `hpatchz` 和许可声明。macOS 在签署整个应用之前先签署对应架构的工具。本地开发无需下载工具。
2. `scripts/delta-update.mjs` 从 GitHub 最新正式 Release 获取上一个 `latest.json` 及匹配的更新包，核对 GitHub 记录的摘要后解包。对最终产物目录而非压缩安装包生成差分，并在 CI 中实际还原、比对目录摘要；macOS 还要对还原产物执行签名、公证票据及 Gatekeeper 检查。
3. 新补丁以 `<target>_<from>_to_<to>.hdiff` 上传到目标版本。`latest.json` 的 `platforms[target].deltas` 按时间从旧到新保留各步的 `payload` 和签名。每个 `payload` 是用原有 Tauri 更新密钥独立签名的 JSON 字符串，绑定平台、版本、源和目标目录摘要、补丁摘要及大小。不要重新序列化字符串内容或修改历史签名。客户端验签后才使用补丁，每步应用前后都校验内容。
4. 首个支持差分的版本、Windows 安装文件增删或单份补丁不划算时，以空的 `deltas` 开始新链。**保留旧 Release 的补丁资产**，历史记录仍指向各自的 Release。发布下一版前请先发布上一版草稿。预发布和部分构建不发布差分索引。

Git tag 必须与 `package.json` 版本完全一致（例如 `v2.25.0-rc.1` 对应 `2.25.0-rc.1`）。包含预发布标识的版本会标记为 GitHub prerelease，并跳过稳定版 `latest.json` 的上传；更新索引合并脚本也拒绝预发布版本。Tauri Action 固定在 v0.6.2 的提交，以保持更新包下载名称稳定。

旧版本 Release 没有签名更新包和 `latest.json`，无法通过更新器安装。首次使用此功能需要手动安装包含更新器的版本；后续签名版本才可应用内升级。

官方更新器配置：[Tauri Updater](https://v2.tauri.app/plugin/updater/)。
