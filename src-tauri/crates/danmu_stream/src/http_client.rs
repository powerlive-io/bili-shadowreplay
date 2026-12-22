use std::time::{Duration, SystemTime};

use reqwest::header::HeaderMap;
use tokio::sync::RwLock;

use crate::DanmuStreamError;

pub struct ApiClient {
    client: RwLock<reqwest::Client>,
    base_cookie: String,
    buvid3: RwLock<String>,
    buvid3_updated_at: RwLock<SystemTime>,
}

impl ApiClient {
    pub fn new(cookies: &str) -> Self {
        let buvid3 = uuid::Uuid::new_v4().to_string();

        Self {
            client: RwLock::new(reqwest::Client::new()),
            base_cookie: cookies.to_string(),
            buvid3: RwLock::new(buvid3),
            buvid3_updated_at: RwLock::new(SystemTime::now()),
        }
    }

    async fn get_current_cookie(&self) -> String {
        // Check if buvid3 needs to be refreshed (every 1 hour)
        let now = SystemTime::now();
        let last_updated = *self.buvid3_updated_at.read().await;

        if let Ok(elapsed) = now.duration_since(last_updated) {
            if elapsed >= Duration::from_secs(3600) {
                // Update buvid3
                let new_buvid3 = uuid::Uuid::new_v4().to_string();
                *self.buvid3.write().await = new_buvid3;
                *self.buvid3_updated_at.write().await = now;
            }
        }

        let buvid3 = self.buvid3.read().await.clone();
        format!("{};buvid3={}", self.base_cookie, buvid3)
    }

    pub async fn get(
        &self,
        url: &str,
        query: Option<&[(&str, &str)]>,
    ) -> Result<reqwest::Response, DanmuStreamError> {
        let cookie = self.get_current_cookie().await;
        let mut header = HeaderMap::new();
        let cookie_value = cookie
            .parse()
            .map_err(|_| DanmuStreamError::MessageParseError {
                err: "Invalid cookie header value".to_string(),
            })?;
        header.insert("cookie", cookie_value);

        let request = self.client.read().await.get(url);
        let result = request
            .query(query.unwrap_or_default())
            .headers(header)
            .timeout(Duration::from_secs(10))
            .send()
            .await;
        if matches!(&result, Err(e) if e.is_connect() || e.is_timeout()) {
            // Reload the system proxy for the next WebSocket handshake,
            // without resetting the account or its buvid3.
            match reqwest::Client::builder().build() {
                Ok(client) => *self.client.write().await = client,
                Err(err) => log::warn!("Danmu HTTP client refresh failed: {err}"),
            }
        }
        Ok(result?.error_for_status()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn danmu_reconnect_replaces_a_stale_proxy_without_changing_cookies() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/nav", listener.local_addr().unwrap());
        let mut api = ApiClient::new("DedeUserID=123");
        let cookie = api.get_current_cookie().await;
        let proxy = tokio::net::TcpSocket::new_v4().unwrap();
        proxy.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        *api.client.get_mut() = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!("http://{}", proxy.local_addr().unwrap())).unwrap())
            .build()
            .unwrap();
        assert!(matches!(
            api.get(&url, None).await,
            Err(DanmuStreamError::HttpError(e)) if e.is_connect()
        ));

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(socket.read(&mut [0; 1024]).await.unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .await
                .unwrap();
        });
        assert_eq!(api.get(&url, None).await.unwrap().status(), 204);
        assert_eq!(api.get_current_cookie().await, cookie);
        server.await.unwrap();
    }
}
