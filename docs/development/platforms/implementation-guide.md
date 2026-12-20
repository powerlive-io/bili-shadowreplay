---
title: "平台实现指南"
---


## 概述

BiliBili ShadowReplay 支持多个直播平台，每个平台的实现位于 `src-tauri/crates/recorder/src/platforms/<platform>/` 目录。

## 支持的平台

- **Bilibili** (哔哩哔哩)
- **Douyin** (抖音)
- **Douyu** (斗鱼)
- **Huya** (虎牙)
- **Kuaishou** (快手)
- **TikTok** (国际版抖音)
- **Twitch**
- **YouTube** (直播录制与直播聊天)

## 平台接口

所有平台实现必须实现 `Recorder` trait：

```rust
#[async_trait]
pub trait Recorder: Send + Sync {
    /// 获取流信息
    async fn get_stream_info(&self) -> Result<StreamInfo, RecorderError>;

    /// 开始录制
    async fn start_recording(
        &self,
        output_path: &Path,
        cancel_token: CancellationToken,
    ) -> Result<(), RecorderError>;

    /// 获取弹幕流
    async fn get_danmaku_stream(&self) -> Result<DanmakuStream, RecorderError>;

    /// 检查直播状态
    async fn is_live(&self) -> Result<bool, RecorderError>;
}

#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub title: String,
    pub streamer: String,
    pub stream_url: String,
    pub quality: StreamQuality,
    pub available_qualities: Vec<StreamQuality>,
}

#[derive(Debug, Clone)]
pub enum StreamQuality {
    High,
    Medium,
    Low,
    Custom(String),
}
```

## 实现新平台

### 1. 创建平台目录

```bash
mkdir -p src-tauri/crates/recorder/src/platforms/newplatform
cd src-tauri/crates/recorder/src/platforms/newplatform
```

### 2. 创建模块文件

```rust
// mod.rs
mod api;
mod recorder;
mod danmaku;

pub use recorder::NewPlatformRecorder;
```

### 3. 实现 API 客户端

```rust
// api.rs
use reqwest::Client;
use serde::{Deserialize, Serialize};

pub struct NewPlatformApi {
    client: Client,
    base_url: String,
}

impl NewPlatformApi {
    pub fn new() -> Self {
        Self {
            client: Client::new(),
            base_url: "https://api.newplatform.com".to_string(),
        }
    }

    /// 获取直播间信息
    pub async fn get_room_info(&self, room_id: &str) -> Result<RoomInfo, ApiError> {
        let url = format!("{}/room/{}", self.base_url, room_id);
        let response = self.client.get(&url).send().await?;

        if !response.status().is_success() {
            return Err(ApiError::RequestFailed(response.status()));
        }

        let room_info: RoomInfo = response.json().await?;
        Ok(room_info)
    }

    /// 获取流地址
    pub async fn get_stream_url(
        &self,
        room_id: &str,
        quality: &str,
    ) -> Result<String, ApiError> {
        let url = format!("{}/stream/{}", self.base_url, room_id);
        let response = self.client
            .get(&url)
            .query(&[("quality", quality)])
            .send()
            .await?;

        let stream_data: StreamData = response.json().await?;
        Ok(stream_data.url)
    }
}

#[derive(Debug, Deserialize)]
pub struct RoomInfo {
    pub room_id: String,
    pub title: String,
    pub streamer: String,
    pub status: i32,  // 1: 直播中, 0: 未开播
}

#[derive(Debug, Deserialize)]
struct StreamData {
    url: String,
    quality: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("Request failed: {0}")]
    RequestFailed(reqwest::StatusCode),

    #[error("Network error: {0}")]
    NetworkError(#[from] reqwest::Error),

    #[error("Parse error: {0}")]
    ParseError(String),
}
```

### 4. 实现录制器

```rust
// recorder.rs
use super::api::NewPlatformApi;
use crate::{Recorder, RecorderError, StreamInfo, StreamQuality};
use async_trait::async_trait;
use std::path::Path;
use tokio_util::sync::CancellationToken;

pub struct NewPlatformRecorder {
    room_id: String,
    api: NewPlatformApi,
    quality: StreamQuality,
}

impl NewPlatformRecorder {
    pub fn new(room_id: String, quality: StreamQuality) -> Self {
        Self {
            room_id,
            api: NewPlatformApi::new(),
            quality,
        }
    }

    /// 从 URL 解析房间 ID
    pub fn parse_room_id(url: &str) -> Result<String, RecorderError> {
        // 实现 URL 解析逻辑
        // 例如: https://newplatform.com/live/12345 -> 12345
        url.split('/').last()
            .ok_or(RecorderError::InvalidUrl)?
            .to_string()
            .into()
    }
}

#[async_trait]
impl Recorder for NewPlatformRecorder {
    async fn get_stream_info(&self) -> Result<StreamInfo, RecorderError> {
        let room_info = self.api.get_room_info(&self.room_id).await
            .map_err(|e| RecorderError::ApiError(e.to_string()))?;

        let quality_str = match &self.quality {
            StreamQuality::High => "high",
            StreamQuality::Medium => "medium",
            StreamQuality::Low => "low",
            StreamQuality::Custom(q) => q,
        };

        let stream_url = self.api.get_stream_url(&self.room_id, quality_str).await
            .map_err(|e| RecorderError::ApiError(e.to_string()))?;

        Ok(StreamInfo {
            title: room_info.title,
            streamer: room_info.streamer,
            stream_url,
            quality: self.quality.clone(),
            available_qualities: vec![
                StreamQuality::High,
                StreamQuality::Medium,
                StreamQuality::Low,
            ],
        })
    }

    async fn start_recording(
        &self,
        output_path: &Path,
        cancel_token: CancellationToken,
    ) -> Result<(), RecorderError> {
        // 获取流信息
        let stream_info = self.get_stream_info().await?;

        // output_path 是本次录制的 .m3u8 播放列表，片段写入同一目录。
        let enabled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let segment_pattern = output_path.with_file_name("segment-%05d.ts");
        let recording = ffmpeg_utils::record_to_hls(
            &stream_info.stream_url,
            output_path,
            &segment_pattern,
            ffmpeg_utils::HlsRecordingOptions::default(),
            enabled.clone(),
        );
        tokio::pin!(recording);

        tokio::select! {
            result = &mut recording => result.map_err(RecorderError::FfmpegError),
            _ = cancel_token.cancelled() => {
                // 停止输入并完成尾段；直接丢弃 future 则中断全部 I/O。
                enabled.store(false, std::sync::atomic::Ordering::Release);
                recording.await.map_err(RecorderError::FfmpegError)
            }
        }
    }

    async fn get_danmaku_stream(&self) -> Result<DanmakuStream, RecorderError> {
        // 实现弹幕流获取
        // 参考 danmu_stream crate
        todo!("Implement danmaku stream")
    }

    async fn is_live(&self) -> Result<bool, RecorderError> {
        let room_info = self.api.get_room_info(&self.room_id).await
            .map_err(|e| RecorderError::ApiError(e.to_string()))?;

        Ok(room_info.status == 1)
    }
}
```

### 5. 实现弹幕支持

```rust
// danmaku.rs
use danmu_stream::{DanmakuStream, DanmakuMessage};
use tokio::net::TcpStream;
use tokio_tungstenite::{connect_async, WebSocketStream};

pub struct NewPlatformDanmaku {
    room_id: String,
}

impl NewPlatformDanmaku {
    pub fn new(room_id: String) -> Self {
        Self { room_id }
    }

    pub async fn connect(&self) -> Result<DanmakuStream, DanmakuError> {
        // 连接到弹幕服务器
        let ws_url = format!("wss://danmaku.newplatform.com/room/{}", self.room_id);
        let (ws_stream, _) = connect_async(&ws_url).await?;

        // 创建弹幕流
        let stream = DanmakuStream::new(ws_stream);

        Ok(stream)
    }

    pub async fn parse_message(&self, data: &[u8]) -> Result<DanmakuMessage, DanmakuError> {
        // 解析平台特定的弹幕消息格式
        // 返回标准化的 DanmakuMessage
        todo!("Implement message parsing")
    }
}
```

### 6. 注册平台

在 `src-tauri/crates/recorder/src/platforms/mod.rs` 中注册新平台：

```rust
pub mod bilibili;
pub mod douyin;
pub mod huya;
pub mod kuaishou;
pub mod tiktok;
pub mod newplatform;  // 添加新平台

use crate::{Recorder, RecorderError, StreamQuality};

pub enum Platform {
    Bilibili,
    Douyin,
    Huya,
    Kuaishou,
    TikTok,
    NewPlatform,  // 添加枚举值
}

impl Platform {
    pub fn from_str(s: &str) -> Result<Self, RecorderError> {
        match s.to_lowercase().as_str() {
            "bilibili" => Ok(Platform::Bilibili),
            "douyin" => Ok(Platform::Douyin),
            "huya" => Ok(Platform::Huya),
            "kuaishou" => Ok(Platform::Kuaishou),
            "tiktok" => Ok(Platform::TikTok),
            "newplatform" => Ok(Platform::NewPlatform),  // 添加匹配
            _ => Err(RecorderError::UnsupportedPlatform(s.to_string())),
        }
    }

    pub fn create_recorder(
        &self,
        room_id: String,
        quality: StreamQuality,
    ) -> Box<dyn Recorder> {
        match self {
            Platform::Bilibili => Box::new(bilibili::BilibiliRecorder::new(room_id, quality)),
            Platform::Douyin => Box::new(douyin::DouyinRecorder::new(room_id, quality)),
            Platform::Huya => Box::new(huya::HuyaRecorder::new(room_id, quality)),
            Platform::Kuaishou => Box::new(kuaishou::KuaishouRecorder::new(room_id, quality)),
            Platform::TikTok => Box::new(tiktok::TikTokRecorder::new(room_id, quality)),
            Platform::NewPlatform => Box::new(newplatform::NewPlatformRecorder::new(room_id, quality)),  // 添加创建逻辑
        }
    }
}
```

## 录制线路与故障切换

`recorder/src/platforms/fallback/` 把候选顺序、探测和失败记录分开。新增平台时按地址的使用方式选择接口：

- **可重复请求的 HLS / HTTP-FLV**：`poll_stream` 只收集 `Candidate`，按平台偏好排序。`open_pull` 调用 `open_candidates`，由它去重、降权、探测并构造 `StreamPull`。不要在探测后重新选择协议或子播放列表。
- **需要在分配录制 ID 前确认画质**：像 Twitch 一样在 `poll_stream` 调用 `select_candidate`。画质变化时不能把新流追加到旧录制。
- **一次性签名或原生选线**：只使用 `SourceHistory`，不额外探测。斗鱼在申请签名时按 `cooldown` 排序，B 站在实际打开播放列表后才调用 `select`，避免把备用节点的错误记在首选节点上。

每个录制器单独保存线路记录。有稳定场次 ID 时调用 `sources.begin`；每次轮询生成时间戳的平台依靠 `reset_live` 清空记录。线路标识应包含协议、主机和稳定的画质或线路名，不含签名、临时参数或候选序号。

实际拉流前 10 秒内出现源站读取错误、异常 FLV EOF 或 HLS 分片下载失败，下一次选线时将该线路降权 60 秒。所有线路都在冷却时仍可重试。用户停止、模式切换、存储错误不触发降权。选线不改变录制分档或重试退避策略。

媒体请求头与页面请求头分开构造。仅对明确可信的 HLS 地址使用 `Candidate::with_cookie`，不要向其他源或媒体分片转发页面 Cookie。诊断日志只记录主机、协议和失败阶段，不打印完整地址。

## 平台特定注意事项

### Bilibili

- 使用 HTTP API 获取流信息
- 支持多种清晰度选择
- 通过 WebSocket 连接接收弹幕
- 需要处理 Cookie 认证（投稿功能）

### Douyin

- 优先原画主备 HLS、原画 FLV，再试独立 `hls_pull_url` 和其他画质
- 使用 WebSocket 接收弹幕
- 流地址有时效性，需要定期刷新

### Huya

- 优先 HTTP-FLV，保留 HLS 备用线路
- 需要解析复杂的流地址格式
- 弹幕协议为自定义二进制格式

### Kuaishou

- 合并页面 `hlsPlayUrl` 与 H.264、H.265 候选，优先真实 HLS，其次 FLV
- 流地址加密，需要解密
- 弹幕格式为 JSON

### TikTok

- 需要处理地区限制
- 同画质优先 HLS 再选 FLV；HLS 探测还会验证媒体分片

### Twitch

- 通过 Twitch Web GraphQL 获取公开播放令牌，再从 usher HLS 端点选择最高可用码率的变体
- 不需要账号 Cookie；直播元数据和封面来自公开 GraphQL 查询
- 通过匿名 `irc-ws.chat.twitch.tv` WebSocket 连接接收 IRC `PRIVMSG` 弹幕，断线后自动重连

### YouTube

- 启动时按码率从高到低打开 HLS 变体。若发生降级，本次录制保持该画质并刷新对应的签名地址，避免反复切回失效变体。

## 测试

为每个平台创建测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_parse_room_id() {
        let url = "https://newplatform.com/live/12345";
        let room_id = NewPlatformRecorder::parse_room_id(url).unwrap();
        assert_eq!(room_id, "12345");
    }

    #[tokio::test]
    async fn test_get_stream_info() {
        let recorder = NewPlatformRecorder::new(
            "12345".to_string(),
            StreamQuality::High,
        );

        let stream_info = recorder.get_stream_info().await.unwrap();
        assert!(!stream_info.stream_url.is_empty());
    }

    #[tokio::test]
    async fn test_is_live() {
        let recorder = NewPlatformRecorder::new(
            "12345".to_string(),
            StreamQuality::High,
        );

        let is_live = recorder.is_live().await.unwrap();
        // 根据实际情况断言
    }
}
```

## 调试技巧

1. **抓包分析**: 使用 Wireshark 或浏览器开发者工具分析平台 API
2. **日志记录**: 添加详细的日志输出
3. **错误处理**: 捕获并记录所有错误
4. **模拟测试**: 使用 mock 数据进行测试

## 最佳实践

1. **错误处理**: 正确处理网络错误、API 错误等
2. **重试机制**: 对临时性错误实现重试
3. **超时控制**: 为所有网络请求设置超时
4. **资源清理**: 确保连接和资源正确释放
5. **文档完善**：用注释说明平台特有的处理逻辑
6. **遵循规范**: 遵守平台的使用条款和 API 限制
