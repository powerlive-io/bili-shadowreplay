---
title: "本地运行测试"
description: "准备依赖、选择测试命令，并排查常见环境问题。"
---

除代码块另有说明外，以下命令均在仓库根目录执行。

## 准备环境

### Node 与 Yarn

安装项目所需的 Node.js 和 Yarn，然后安装锁定的依赖：

```bash
yarn install --frozen-lockfile
```

文档站依赖独立安装，相关命令见[持续集成与文档检查](ci.md)。

### Rust 与原生依赖

使用 rustup 安装 Rust 后，仓库会按 `rust-toolchain.toml` 选择指定版本的工具链，包括 rustfmt 和 Clippy。无需修改全局默认版本：

```bash
rustc --version
cargo --version
git submodule update --init --recursive
yarn setup:kache
```

仓库 Cargo 配置默认使用 kache；缺少它会在编译前报错。完整构建还需要 Tauri、FFmpeg、Skia 和相关语音库依赖：

- [FFmpeg 源码构建配置](../../getting-started/config/ffmpeg.md#从源码构建)：各系统的 SDK、动态库及可选 CLI 配置。
- [原生渲染构建](../native-overlay.md)：Skia、Vulkan 和平台工具链要求。
- [平台与实机验收](platform-validation.md)：Windows 直接运行 Cargo 的准备命令，以及 macOS/Windows 自动启动流程的验收。

FFmpeg 开发头文件和共享库必须匹配目标架构。不要仅安装 `ffmpeg` 可执行文件，也不要把机器专属的 SDK 路径写入共享 Cargo 配置。直接运行 Cargo 不会经过 `yarn tauri` 的自动环境准备。

## 前端与脚本测试

```bash
# 运行 scripts/tests/ 下全部 *.test.mjs
yarn test

# 按改动范围运行已有的测试组
yarn test:agent
yarn test:state-refresh
yarn test:live-preview
yarn test:danmu-content
yarn test:updater
yarn test:subtitle

# Svelte 与 TypeScript 静态检查，不是运行时测试
yarn run check
```

这些测试通过 Node 测试运行器执行；部分平台专属用例会在其他系统上跳过。

## Playwright 端到端测试

按上文准备可直接用 Cargo 编译 headless 的环境，并安装 Google Chrome（需要 H.264/AAC 解码）、`ffmpeg` 和 `ffprobe`。测试视频依赖 FFmpeg 的 `libx264`、AAC 编码器和 `drawtext` 滤镜；Playwright 录屏还需要自己的 FFmpeg：

```bash
yarn playwright install ffmpeg
yarn tsc -p e2e
yarn test:e2e

# 单独运行一条链路，显示浏览器
yarn test:e2e e2e/live.spec.ts --headed
```

`yarn test:e2e` 会构建网页和 `--no-default-features --features e2e` 的 Rust 程序。每个用例独立启动 headless 进程和本机回环平台服务，使用 `test-results/` 下的配置、SQLite、录制目录和输出目录。无需启动已有 BSR、填写 Cookie 或连接真实直播间。`e2e` 是专用测试构建，不要用它部署服务。

- 直播用例复用 recorder 的 B 站 JSON 样本，模拟开播、滚动 HLS 和二进制弹幕。断流用例主动断开播放列表连接，检查重新取流和录制文件增长。重启会停止进程，再从同一数据目录启动。
- 编辑用例从 12 秒 MP4 保留第 2 至 8 秒。下载后核对音视频时长、画面时间码和字幕出现区间，并逐秒比较闪光和音频脉冲的时间差。
- 投稿用例由本机接口核对分片和稿件参数，确认任务进行中后，分别返回成功和拒绝。不会向 B 站投稿。

失败时运行 `yarn playwright show-report` 查看操作轨迹、截图、录屏和后端日志，也可以用 `yarn playwright show-trace <trace.zip 路径>` 打开单条轨迹。再次运行前请另存需要保留的 `test-results/` 和 `playwright-report/`。

## Rust 单元与集成测试

以下命令先切换到 `src-tauri`，后续命令都在该目录执行：

```bash
cd src-tauri

# 工作区库测试；排除 whisper-cpp-rs 自身的测试目标
cargo test --workspace --lib --exclude whisper-cpp-rs

# recorder 包的测试
cargo test --package recorder

# 只运行 recorder 的全部集成测试目标
cargo test --package recorder --test '*'

# 指定集成测试文件
cargo test --package recorder --test integration_test

# 显示测试中的输出
cargo test --package recorder -- --nocapture

# 按名称筛选单个测试
cargo test --package recorder test_platform_type_string_conversion
```

`--exclude whisper-cpp-rs` 只排除工作区测试目标，不会阻止其他包把它作为依赖编译，因此不能替代子模块初始化和 CMake 安装。

## 原生媒体与应用测试

在仓库根目录执行：

```bash
cargo test --manifest-path src-tauri/Cargo.toml --package ffmpeg_utils
cargo test --manifest-path src-tauri/Cargo.toml --package recorder --lib core::hls_recorder::tests
cargo test --manifest-path src-tauri/Cargo.toml --package bili-shadowreplay ffmpeg::audio
cargo test --manifest-path src-tauri/Cargo.toml --package bili-shadowreplay material::tests
```

应用二进制目标中的测试不包含在 `--workspace --lib` 中。按需运行默认配置或无界面配置：

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --features headless
```

媒体验证的比较规则和覆盖范围见[音频回归测试](audio.md)与[视频与录制回归测试](video-recording.md)。验证真实直播或硬件时，按名称选择需要的用例，不要一次运行所有默认忽略的测试。

## 常见问题

### 找不到 OpenSSL 或 pkg-config

Ubuntu/Debian 可安装：

```bash
sudo apt-get install -y libssl-dev pkg-config
```

如果已安装，检查 `PKG_CONFIG_PATH` 是否包含对应架构的 `.pc` 文件目录。`/usr/lib/x86_64-linux-gnu/pkgconfig` 只适用于相应的 Linux x86_64 环境，不应照搬到 macOS、Windows 或其他架构。

### 找不到 whisper.cpp 的 CMakeLists.txt

在仓库根目录初始化子模块，并确认已安装 CMake：

```bash
git submodule update --init --recursive
```

排除 `whisper-cpp-rs` 测试目标不保证跳过其依赖构建，见前面的说明。

### macOS 链接器提示 unknown architecture arm64e.x1-macos

检查当前 SDK 与链接器是否兼容。若本机确实安装了兼容的旧 SDK，可临时指定，例如：

```bash
export SDKROOT=/Library/Developer/CommandLineTools/SDKs/MacOSX26.sdk
```

路径仅为示例，应以本机已安装的 SDK 为准，不要将此设置提交到仓库。

### 测试超时

- 异步测试应使用 `#[tokio::test]` 或显式管理运行时，避免在缺少运行时的情况下等待异步任务。
- 本地 HTTP 测试需要允许监听回环地址，不能把监听失败当作外部平台故障。
- 检查是否误选了真实网络或设备测试，以及测试是否为阻塞 I/O 配置了超时和取消机制。
