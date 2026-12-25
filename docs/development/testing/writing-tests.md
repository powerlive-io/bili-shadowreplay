---
title: "编写测试与维护数据"
description: "单元测试、HTTP 模拟、测试数据更新和确定性测试规范。"
---

## 测试放置与基本规范

- Rust 单元测试放在对应模块的 `#[cfg(test)] mod tests` 中，集成测试放在对应包的 `tests/` 下。
- 前端逻辑和 Node.js 脚本测试放在 `scripts/tests/*.test.mjs`，由 `yarn test` 自动发现。平台采集脚本的离线测试见下文。
- 普通回归不访问生产平台 API；使用本地测试数据和模拟 HTTP 服务。真实网络测试单独标记为 `#[ignore]`，注明执行条件。
- 除成功路径外，还应覆盖无效输入、失败、取消和清理。涉及文件输出时，验证失败不会破坏已有结果。
- 使用独立临时目录并可靠清理；异步测试使用正确的运行时，网络与任务等待应有超时。
- 避免依赖真实时间、直播间状态或不稳定的调度顺序。耗时、硬件和模型测试应与快速回归分离。

## 单元测试

以下是模块内测试的结构示例，`my_function` 代表被测函数：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_my_function() {
        assert_eq!(my_function(5), 10);
    }
}
```

集成测试放在例如 `src-tauri/crates/recorder/tests/my_test.rs` 中，通过包的公开接口验证行为。异步场景使用 `#[tokio::test]`。

## 模拟 HTTP 服务

平台 API 测试使用 [wiremock](https://docs.rs/wiremock/) 模拟 HTTP 响应：

```rust
use wiremock::{MockServer, Mock, ResponseTemplate};
use wiremock::matchers::{method, path};

#[tokio::test]
async fn test_with_mock_server() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/endpoint"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&mock_server)
        .await;

    // 将 mock_server.uri() 传给可配置基础地址的适配器方法，
    // 例如 get_room_info_with_base(...)，再断言解析结果和错误行为。
}
```

示例只展示测试结构。编写用例时，要调用实际被测接口并添加断言。模拟服务除了返回响应，还应校验收到的请求方法、路径和参数。

## 维护平台测试数据

平台响应位于 `src-tauri/crates/recorder/tests/fixtures/`，媒体样本位于 `src-tauri/tests/video/`。

采集脚本只更新下表中的文件。其他平台在 Rust 测试中手写的边界用例、`probe-*.ts` 和音视频样本不随它更新。

| 文件 | 内容 |
| --- | --- |
| `bilibili_room_info.json`、`bilibili_play_url.json`、`bilibili_user_info.json` | 哔哩哔哩房间、播放地址与主播资料。`get_anchor_in_room` 提供 UID、昵称和头像，不提供简介，`sign` 留空 |
| `douyin_room_info.json`、`douyin_room_offline.json`、`douyin_meta.txt` | 抖音 H5 reflow 开播响应、派生的离线样本及房间标识 |
| `huya_room_page.html` | `m.huya.com` 页面及 `HNF_GLOBAL_INIT` |
| `kuaishou_initial_state.json`、`kuaishou_room_*.json` | 快手页面当前房间及从中派生的房间、离线样本 |
| `test_playlist.m3u8` | 真实哔哩哔哩 fMP4 HLS 播放列表片段 |

### 更新数据

使用 Python 3.10+，无需安装第三方库。采集需要联网，普通测试和 CI 不会联网刷新。**可以先不配置任何环境变量**。默认从 B 站公开推荐列表、抖音直播分区和快手首页各选最多三个不同房间，逐个验证开播状态及播放流；虎牙使用固定候选，也接受有效的离线页。

| 平台 | Cookie 环境变量 | 可选候选房间环境变量 |
| --- | --- | --- |
| `bilibili` | `TEST_BILIBILI_COOKIE`（可选） | `TEST_BILIBILI_ROOM_IDS`：数字房间号，需有直播中的 fMP4 HLS 流 |
| `douyin` | `TEST_DOUYIN_COOKIE`（可选） | `TEST_DOUYIN_ROOM_IDS`：`live.douyin.com/` 后的数字，需要正在直播 |
| `huya` | `TEST_HUYA_COOKIE`（可选） | `TEST_HUYA_ROOM_IDS`：数字房间号，也接受有效的离线页 |
| `kuaishou` | `TEST_KUAISHOU_COOKIE`（可选） | `TEST_KUAISHOU_ROOM_IDS`：`/u/` 后的用户 ID，需要正在直播。未设置时从匿名首页选取最多三个候选 |

每个房间变量可填写多个英文逗号分隔的 ID，按顺序尝试，**替换**默认候选并跳过公开列表请求。如果指定的主播都已下播，可取消设置对应变量，恢复自动选择。

如需登录态，请使用专用测试账号，通过本地密钥管理器或定时任务的保密环境变量注入 Cookie 请求头的值（单行 `name=value; name2=value2`，不带 `Cookie:`）。脚本不加载 `.env`，不要把凭据填入源码、命令行、日志或仓库文件。抖音 Cookie 用于 `live.douyin.com` 和 `webcast.amemv.com`；B 站 Cookie 仅用于 `api.live.bilibili.com`。公开列表、播放列表 CDN 和重定向请求不携带 Cookie。

```bash
# 仓库根目录执行。先验证，不改样本；也可以指定独立输出目录审查
python3 scripts/fetch_test_fixtures.py --dry-run
python3 scripts/fetch_test_fixtures.py --platform huya kuaishou --output-dir ./fixtures.local

# 定期执行这一行，默认写入 recorder 的 tests/fixtures/
python3 scripts/fetch_test_fixtures.py
```

例如在定时任务中设置每周一 20:00 运行，替换仓库和 Python 的绝对路径，避免多个任务同时写同一目录：

```cron
0 20 * * 1 cd /path/to/bili-shadowreplay && /usr/bin/python3 scripts/fetch_test_fixtures.py
```

脚本按平台整组采集、校验和脱敏后再替换文件。某个平台失败时保留其旧数据，其他平台继续更新。退出码 `0` 表示所选平台全部成功，`1` 表示至少一项失败。以最后的汇总为准，单个候选失败不代表整个平台失败。检查对应接口的错误码和房间状态，再按提示用 `--platform` 单独重试。脚本不注册定时任务，也不自动提交。

写盘时每个文件独立原子替换，写入失败会尝试回滚。进程被强制终止或回滚失败时，输出目录中可能留下 `.fixture-refresh/`，后续写入会被阻止。确认没有采集任务在运行后，检查并用其中的 `.bak` 恢复原文件，再移走该目录并重跑。

生成的样本用于离线解析，不可用于实际拉流。脚本会筛选公开字段，移除播放地址中的签名参数，包括抖音嵌套 JSON、虎牙 Base64 地址等；离线样本由同次采集的数据派生，并非第二次请求。**提交前仍需审查差异**，确认没有凭据、可用签名或无关个人信息，再运行测试：

```bash
git diff -- src-tauri/crates/recorder/tests/fixtures
PYTHONPATH=scripts python3 -B -m unittest discover -s scripts/tests -p 'test_*fixtures.py'
cargo test --manifest-path src-tauri/Cargo.toml -p recorder --locked --tests
```

### 读取数据

通过 `CARGO_MANIFEST_DIR` 定位，避免依赖测试启动目录：

```rust
fn load_fixture(name: &str) -> String {
    let fixture_path = format!("{}/tests/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read_to_string(fixture_path).unwrap()
}
```

## 参考资料

- [Rust 测试章节](https://doc.rust-lang.org/book/ch11-00-testing.html)
- [wiremock 文档](https://docs.rs/wiremock/)
- [Tokio 测试指南](https://tokio.rs/tokio/topics/testing)

测试基础设施问题可通过仓库 Issue 反馈；请附执行命令、系统环境和已脱敏的错误输出。
