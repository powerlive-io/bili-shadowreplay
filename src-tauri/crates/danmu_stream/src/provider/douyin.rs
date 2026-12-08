mod messages;

use std::future::Future;
use std::io::Read;
use std::time::Duration;

use async_trait::async_trait;
use deno_core::v8;
use deno_core::JsRuntime;
use deno_core::RuntimeOptions;
use flate2::read::GzDecoder;
use futures_util::{SinkExt, TryStreamExt};
use log::debug;
use log::{error, info};
use messages::*;
use prost::bytes::Bytes;
use prost::Message;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::time::{self, Instant, MissedTickBehavior};
use tokio_tungstenite::{
    connect_async, tungstenite::Message as WsMessage, MaybeTlsStream, WebSocketStream,
};
use tokio_util::task::AbortOnDropHandle;

use crate::{provider::DanmuProvider, DanmuMessage, DanmuMessageType, DanmuStreamError, LiveEvent};
use serde_json::json;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct DouyinDanmu {
    room_id: String,
    cookie: String,
    stop: watch::Sender<bool>,
}

impl DouyinDanmu {
    async fn connect(
        &self,
    ) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, DanmuStreamError> {
        let url = self.get_wss_url().await?;

        let request = tokio_tungstenite::tungstenite::http::Request::builder()
            .uri(url)
            .header(
                tokio_tungstenite::tungstenite::http::header::COOKIE,
                self.cookie.as_str(),
            )
            .header(
                tokio_tungstenite::tungstenite::http::header::REFERER,
                "https://live.douyin.com/",
            )
            .header(
                tokio_tungstenite::tungstenite::http::header::USER_AGENT,
                USER_AGENT,
            )
            .header(
                tokio_tungstenite::tungstenite::http::header::HOST,
                "webcast5-ws-web-hl.douyin.com",
            )
            .header(
                tokio_tungstenite::tungstenite::http::header::UPGRADE,
                "websocket",
            )
            .header(
                tokio_tungstenite::tungstenite::http::header::CONNECTION,
                "Upgrade",
            )
            .header(
                tokio_tungstenite::tungstenite::http::header::SEC_WEBSOCKET_VERSION,
                "13",
            )
            .header(
                tokio_tungstenite::tungstenite::http::header::SEC_WEBSOCKET_EXTENSIONS,
                "permessage-deflate; client_max_window_bits",
            )
            .header(
                tokio_tungstenite::tungstenite::http::header::SEC_WEBSOCKET_KEY,
                "V1Yza5x1zcfkembl6u/0Pg==",
            )
            .body(())
            .map_err(|e| DanmuStreamError::WebsocketError {
                err: format!("Failed to build douyin websocket request: {e}"),
            })?;

        let (ws_stream, response) =
            connect_async(request)
                .await
                .map_err(|e| DanmuStreamError::WebsocketError {
                    err: format!("Failed to connect to douyin websocket: {}", e),
                })?;

        // Log the response status for debugging
        info!("WebSocket connection response: {:?}", response.status());

        Ok(ws_stream)
    }

    async fn get_wss_url(&self) -> Result<String, DanmuStreamError> {
        let room_id = self.room_id.clone();
        tokio::task::spawn_blocking(move || Self::sign_wss_url(&room_id))
            .await
            .map_err(|e| DanmuStreamError::WebsocketError {
                err: format!("Douyin signing worker failed: {e}"),
            })?
    }

    fn sign_wss_url(room_id: &str) -> Result<String, DanmuStreamError> {
        // Create a new V8 runtime
        let mut runtime = JsRuntime::new(RuntimeOptions::default());

        // Add global CryptoJS object
        let crypto_js = include_str!("douyin/crypto-js.min.js");
        runtime
            .execute_script(
                "<crypto-js.min.js>",
                deno_core::FastString::from_static(crypto_js),
            )
            .map_err(|e| DanmuStreamError::WebsocketError {
                err: format!("Failed to execute crypto-js: {}", e),
            })?;

        // Load and execute the sign.js file
        let js_code = include_str!("douyin/webmssdk.js");
        runtime
            .execute_script("<sign.js>", deno_core::FastString::from_static(js_code))
            .map_err(|e| DanmuStreamError::WebsocketError {
                err: format!("Failed to execute JavaScript: {}", e),
            })?;

        // Call the get_wss_url function
        let sign_call = format!("get_wss_url(\"{room_id}\")");
        let result = runtime
            .execute_script("<sign_call>", deno_core::FastString::from(sign_call))
            .map_err(|e| DanmuStreamError::WebsocketError {
                err: format!("Failed to execute JavaScript: {}", e),
            })?;

        // Get the result from the V8 runtime
        let scope = &mut runtime.handle_scope();
        let local = v8::Local::new(scope, result);
        let url = local
            .to_string(scope)
            .ok_or_else(|| DanmuStreamError::WebsocketError {
                err: "Failed to read douyin websocket URL from JavaScript result".to_string(),
            })?
            .to_rust_string_lossy(scope);

        debug!("Douyin wss url: {}", url);

        Ok(url)
    }

    async fn handle_connection<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut socket: WebSocketStream<S>,
        tx: &mpsc::UnboundedSender<DanmuMessageType>,
    ) -> Result<(), DanmuStreamError> {
        let mut stop = self.stop.subscribe();
        let exchange = async {
            let mut heartbeat =
                time::interval_at(Instant::now() + HEARTBEAT_INTERVAL, HEARTBEAT_INTERVAL);
            heartbeat.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = heartbeat.tick() => {
                        socket.send(WsMessage::Binary(Bytes::from_static(b"\x3a\x02hb"))).await?;
                    }
                    message = socket.try_next() => match message? {
                        Some(WsMessage::Binary(data)) => {
                            match handle_binary_message(&data, tx, &self.room_id).await {
                                Ok(Some(ack)) => {
                                    socket.send(WsMessage::binary(ack.encode_to_vec())).await?;
                                }
                                Ok(None) => {}
                                Err(e) => debug!("Failed to handle Douyin message: {e}"),
                            }
                        }
                        // Tungstenite queues the matching Pong and Close replies when reading.
                        Some(WsMessage::Ping(_)) => socket.flush().await?,
                        Some(WsMessage::Close(_)) => {
                            socket.flush().await?;
                            break;
                        }
                        None => break,
                        _ => {}
                    },
                }
            }
            Ok::<(), tokio_tungstenite::tungstenite::Error>(())
        };

        // Cancellation also interrupts a blocked write. No task or socket half
        // can outlive this connection when the recorder drops the start future.
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => {}
            result = exchange => return result.map_err(|e| DanmuStreamError::WebsocketError {
                err: e.to_string(),
            }),
        }
        let _ = time::timeout(Duration::from_secs(1), socket.close(None)).await;
        Ok(())
    }
}

async fn handle_binary_message(
    data: &[u8],
    tx: &mpsc::UnboundedSender<DanmuMessageType>,
    room_id: &str,
) -> Result<Option<PushFrame>, DanmuStreamError> {
    // First decode the PushFrame
    let push_frame = PushFrame::decode(Bytes::from(data.to_vec())).map_err(|e| {
        DanmuStreamError::WebsocketError {
            err: format!("Failed to decode PushFrame: {}", e),
        }
    })?;

    // Decompress the payload
    let mut decoder = GzDecoder::new(push_frame.payload.as_slice());
    let mut decompressed = Vec::new();
    decoder
        .read_to_end(&mut decompressed)
        .map_err(|e| DanmuStreamError::WebsocketError {
            err: format!("Failed to decompress payload: {}", e),
        })?;

    // Decode the Response from decompressed payload
    let response = Response::decode(Bytes::from(decompressed)).map_err(|e| {
        DanmuStreamError::WebsocketError {
            err: format!("Failed to decode Response: {}", e),
        }
    })?;

    // if payload_package.needAck:
    // obj = PushFrame()
    // obj.payloadType = 'ack'
    // obj.logId = log_id
    // obj.payloadType = payload_package.internalExt
    // ack = obj.SerializeToString()
    let mut ack = None;
    if response.need_ack {
        let ack_msg = PushFrame {
            payload_type: "ack".to_string(),
            log_id: push_frame.log_id,
            payload_encoding: "".to_string(),
            payload: vec![],
            seq_id: 0,
            service: 0,
            method: 0,
            headers_list: vec![],
        };

        debug!("Need to respond ack: {:?}", ack_msg);

        ack = Some(ack_msg);
    }

    for message in response.messages_list {
        match message.method.as_str() {
            "WebcastChatMessage" => {
                let chat_msg =
                    DouyinChatMessage::decode(message.payload.as_slice()).map_err(|e| {
                        DanmuStreamError::WebsocketError {
                            err: format!("Failed to decode chat message: {}", e),
                        }
                    })?;
                if let Some(user) = chat_msg.user {
                    let danmu_msg = DanmuMessage {
                        room_id: room_id.to_string(),
                        user_id: user.id,
                        user_name: user.nick_name,
                        message: chat_msg.content,
                        color: 0xffffff,
                        timestamp: chat_msg.event_time as i64 * 1000,
                    };
                    debug!("Received danmu message: {:?}", danmu_msg);
                    tx.send(DanmuMessageType::DanmuMessage(danmu_msg))
                        .map_err(|e| DanmuStreamError::WebsocketError {
                            err: format!("Failed to send message to channel: {}", e),
                        })?;
                }
            }
            "WebcastGiftMessage" => {
                let gift_msg = GiftMessage::decode(message.payload.as_slice()).map_err(|e| {
                    DanmuStreamError::WebsocketError {
                        err: format!("Failed to decode gift message: {}", e),
                    }
                })?;
                if let Some(user) = gift_msg.user {
                    if let Some(gift) = gift_msg.gift {
                        log::debug!("Received gift: {} from user: {}", gift.name, user.nick_name);
                        let event = LiveEvent::new(
                            "douyin",
                            room_id,
                            "gift",
                            json!({
                                "user_id": user.id,
                                "user_name": user.nick_name,
                                "gift_name": gift.name,
                                "count": gift_msg.repeat_count.max(gift_msg.combo_count).max(1),
                                "diamond_count": gift.diamond_count,
                            }),
                        )
                        .with_raw(json!({
                            "method": "WebcastGiftMessage",
                            "payload_hex": hex::encode(&message.payload),
                        }));
                        tx.send(DanmuMessageType::Event(event)).map_err(|e| {
                            DanmuStreamError::WebsocketError {
                                err: format!("Failed to send gift event: {}", e),
                            }
                        })?;
                    }
                }
            }
            "WebcastLikeMessage" => {
                let like_msg = LikeMessage::decode(message.payload.as_slice()).map_err(|e| {
                    DanmuStreamError::WebsocketError {
                        err: format!("Failed to decode like message: {}", e),
                    }
                })?;
                if let Some(user) = like_msg.user {
                    log::debug!(
                        "Received {} likes from user: {}",
                        like_msg.count,
                        user.nick_name
                    );
                    let event = LiveEvent::new(
                        "douyin",
                        room_id,
                        "like",
                        json!({
                            "user_id": user.id,
                            "user_name": user.nick_name,
                            "count": like_msg.count,
                            "total": like_msg.total,
                        }),
                    )
                    .with_raw(json!({
                        "method": "WebcastLikeMessage",
                        "payload_hex": hex::encode(&message.payload),
                    }));
                    tx.send(DanmuMessageType::Event(event)).map_err(|e| {
                        DanmuStreamError::WebsocketError {
                            err: format!("Failed to send like event: {}", e),
                        }
                    })?;
                }
            }
            "WebcastMemberMessage" => {
                let member_msg =
                    MemberMessage::decode(message.payload.as_slice()).map_err(|e| {
                        DanmuStreamError::WebsocketError {
                            err: format!("Failed to decode member message: {}", e),
                        }
                    })?;
                if let Some(user) = member_msg.user {
                    log::debug!(
                        "Member joined: {} (Action: {})",
                        user.nick_name,
                        member_msg.action_description
                    );
                    let event = LiveEvent::new(
                        "douyin",
                        room_id,
                        "enter",
                        json!({
                            "user_id": user.id,
                            "user_name": user.nick_name,
                            "action": member_msg.action_description,
                        }),
                    )
                    .with_raw(json!({
                        "method": "WebcastMemberMessage",
                        "payload_hex": hex::encode(&message.payload),
                    }));
                    tx.send(DanmuMessageType::Event(event)).map_err(|e| {
                        DanmuStreamError::WebsocketError {
                            err: format!("Failed to send member event: {}", e),
                        }
                    })?;
                }
            }
            _ => {
                debug!("Unknown message: {:?}", message);
            }
        }
    }

    Ok(ack)
}

#[async_trait]
impl DanmuProvider for DouyinDanmu {
    async fn new(identifier: &str, room_id: &str) -> Result<Self, DanmuStreamError> {
        Ok(Self {
            room_id: room_id.to_string(),
            cookie: identifier.to_string(),
            stop: watch::Sender::new(false),
        })
    }

    async fn start(
        &self,
        tx: mpsc::UnboundedSender<DanmuMessageType>,
    ) -> Result<(), DanmuStreamError> {
        run_scoped_driver(self.clone().run(tx)).await
    }

    async fn stop(&self) -> Result<(), DanmuStreamError> {
        self.stop.send_replace(true);
        Ok(())
    }
}

// The recorder can stop polling start() while persisting an event. Keep the
// entire connection/retry loop scheduled, but never detach it on cancellation.
async fn run_scoped_driver(
    driver: impl Future<Output = Result<(), DanmuStreamError>> + Send + 'static,
) -> Result<(), DanmuStreamError> {
    AbortOnDropHandle::new(tokio::spawn(driver))
        .await
        .map_err(|e| DanmuStreamError::WebsocketError {
            err: format!("Douyin connection task failed: {e}"),
        })?
}

impl DouyinDanmu {
    async fn run(
        self,
        tx: mpsc::UnboundedSender<DanmuMessageType>,
    ) -> Result<(), DanmuStreamError> {
        let mut retry_count = 0;
        const RETRY_DELAY: Duration = Duration::from_secs(5);
        info!(
            "Douyin WebSocket connection started, room_id: {}",
            self.room_id
        );

        let mut stop = self.stop.subscribe();
        loop {
            let connection = tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => break,
                connection = self.connect() => connection,
            };
            let result = match connection {
                Ok(socket) => self.handle_connection(socket, &tx).await,
                Err(e) => Err(e),
            };
            if *stop.borrow() {
                break;
            }
            match result {
                Ok(_) => {
                    info!(
                        "Douyin WebSocket connection closed normally, room_id: {}",
                        self.room_id
                    );
                    retry_count = 0;
                }
                Err(e) => {
                    error!("Douyin WebSocket connection error: {}", e);
                    retry_count += 1;
                }
            }

            info!(
                "Retrying connection in {} seconds... (Attempt {}), room_id: {}",
                RETRY_DELAY.as_secs(),
                retry_count,
                self.room_id
            );
            tokio::select! {
                _ = stop.wait_for(|stopped| *stopped) => break,
                _ = time::sleep(RETRY_DELAY) => {}
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;
    use tokio::io::{duplex, DuplexStream};
    use tokio_tungstenite::tungstenite::protocol::Role;

    #[tokio::test]
    async fn signs_websocket_url_offline() {
        crate::init_douyin_signing();
        let provider = DouyinDanmu::new("", "123").await.unwrap();
        let url = url::Url::parse(&provider.get_wss_url().await.unwrap()).unwrap();
        assert_eq!(url.scheme(), "wss");
        assert!(url
            .query_pairs()
            .any(|(key, value)| key == "signature" && !value.is_empty()));
    }

    async fn sockets() -> (WebSocketStream<DuplexStream>, WebSocketStream<DuplexStream>) {
        let (client, server) = duplex(4096);
        (
            WebSocketStream::from_raw_socket(client, Role::Client, None).await,
            WebSocketStream::from_raw_socket(server, Role::Server, None).await,
        )
    }

    #[tokio::test(start_paused = true)]
    async fn connection_sends_pongs_ack_and_periodic_heartbeats() {
        let provider = DouyinDanmu::new("", "1").await.unwrap();
        let (socket, mut peer) = sockets().await;
        let (tx, _rx) = mpsc::unbounded_channel();
        let server = async {
            for n in 0..40 {
                let payload = Bytes::from(vec![n]);
                peer.send(WsMessage::Ping(payload.clone())).await.unwrap();
                assert_eq!(
                    peer.try_next().await.unwrap(),
                    Some(WsMessage::Pong(payload))
                );
            }

            let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
            gzip.write_all(
                &Response {
                    need_ack: true,
                    ..Response::default()
                }
                .encode_to_vec(),
            )
            .unwrap();
            let frame = PushFrame {
                log_id: 42,
                payload: gzip.finish().unwrap(),
                ..PushFrame::default()
            };
            peer.send(WsMessage::binary(frame.encode_to_vec()))
                .await
                .unwrap();
            let Some(WsMessage::Binary(data)) = peer.try_next().await.unwrap() else {
                panic!("expected binary ACK");
            };
            let ack = PushFrame::decode(data).unwrap();
            assert_eq!(ack.payload_type, "ack");
            assert_eq!(ack.log_id, 42);

            for _ in 0..2 {
                assert_eq!(
                    peer.try_next().await.unwrap(),
                    Some(WsMessage::binary(b"\x3a\x02hb".to_vec()))
                );
            }
            peer.close(None).await.unwrap();
            assert!(matches!(
                peer.try_next().await.unwrap(),
                Some(WsMessage::Close(_))
            ));
        };
        time::timeout(HEARTBEAT_INTERVAL * 3, async {
            let (result, ()) = tokio::join!(provider.handle_connection(socket, &tx), server);
            result.unwrap();
        })
        .await
        .expect("connection stalled");
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_an_idle_connection_sends_close_without_waiting_for_heartbeat() {
        let provider = DouyinDanmu::new("", "1").await.unwrap();
        let (socket, mut peer) = sockets().await;
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut connection = Box::pin(provider.handle_connection(socket, &tx));
        assert!(futures_util::poll!(&mut connection).is_pending());
        provider.stop().await.unwrap();
        time::timeout(Duration::from_secs(2), connection)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            peer.try_next().await.unwrap(),
            Some(WsMessage::Close(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn unpolled_driver_keeps_servicing_socket_until_dropped() {
        let provider = DouyinDanmu::new("", "1").await.unwrap();
        let (socket, mut peer) = sockets().await;
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut driver = Box::pin(run_scoped_driver(async move {
            provider.handle_connection(socket, &tx).await
        }));
        assert!(futures_util::poll!(&mut driver).is_pending());

        // Do not poll the driver handle again: this is the state while the
        // recorder waits for space in the persistence queue.
        time::timeout(HEARTBEAT_INTERVAL * 2, async {
            let ping = Bytes::from_static(b"backpressure");
            peer.send(WsMessage::Ping(ping.clone())).await.unwrap();
            assert_eq!(peer.try_next().await.unwrap(), Some(WsMessage::Pong(ping)));
            assert_eq!(
                peer.try_next().await.unwrap(),
                Some(WsMessage::binary(b"\x3a\x02hb".to_vec()))
            );
        })
        .await
        .expect("socket stalled while the recorder was busy");
        drop(driver);

        // No Close handshake on cancellation: the transport itself must be gone,
        // not held open until a detached reader or heartbeat eventually exits.
        let message = time::timeout(Duration::from_secs(1), peer.try_next())
            .await
            .expect("cancelled connection still owns the socket");
        assert!(matches!(message, Err(_) | Ok(None)));
    }
}
