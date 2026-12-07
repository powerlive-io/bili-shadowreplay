use std::sync::Arc;

use tokio::sync::{mpsc, watch, Mutex};

use crate::{
    provider::{new, DanmuProvider, ProviderType},
    DanmuMessageType, DanmuStreamError,
};

#[derive(Clone)]
pub struct DanmuStream {
    pub provider_type: ProviderType,
    pub identifier: String,
    pub room_id: String,
    pub provider: Arc<dyn DanmuProvider>,
    // Serialize starts, not stop: providers may only run one connection loop.
    tx: Arc<Mutex<mpsc::UnboundedSender<DanmuMessageType>>>,
    rx: Arc<Mutex<mpsc::UnboundedReceiver<DanmuMessageType>>>,
    stopped: watch::Sender<bool>,
}

impl DanmuStream {
    pub async fn new(
        provider_type: ProviderType,
        identifier: &str,
        room_id: &str,
    ) -> Result<Self, DanmuStreamError> {
        let (tx, rx) = mpsc::unbounded_channel();
        let provider = new(provider_type, identifier, room_id).await?;
        Ok(Self {
            provider_type,
            identifier: identifier.to_string(),
            room_id: room_id.to_string(),
            provider: Arc::from(provider),
            tx: Arc::new(Mutex::new(tx)),
            rx: Arc::new(Mutex::new(rx)),
            stopped: watch::Sender::new(false),
        })
    }

    pub async fn start(&self) -> Result<(), DanmuStreamError> {
        let tx = self.tx.lock().await;
        if *self.stopped.borrow() {
            return Ok(());
        }
        self.provider.start(tx.clone()).await
    }

    pub async fn stop(&self) -> Result<(), DanmuStreamError> {
        self.provider.stop().await?;
        self.stopped.send_replace(true);
        // A pending recv owns the receiver; wake it to close and drain instead
        // of waiting for the lock it is holding.
        if let Ok(mut rx) = self.rx.try_lock() {
            rx.close();
        }
        Ok(())
    }

    pub async fn recv(&self) -> Result<Option<DanmuMessageType>, DanmuStreamError> {
        let mut rx = self.rx.lock().await;
        let mut stopped = self.stopped.subscribe();
        tokio::select! {
            biased;
            _ = stopped.wait_for(|s| *s) => rx.close(),
            message = rx.recv() => return Ok(message),
        }
        Ok(rx.recv().await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use futures_util::poll;
    use std::time::Duration;
    use tokio::{sync::Notify, time::timeout};

    #[derive(Default)]
    struct IdleProvider(Notify);

    #[async_trait]
    impl DanmuProvider for IdleProvider {
        async fn new(_: &str, _: &str) -> Result<Self, DanmuStreamError> {
            Ok(Self::default())
        }

        async fn start(
            &self,
            _tx: mpsc::UnboundedSender<DanmuMessageType>,
        ) -> Result<(), DanmuStreamError> {
            self.0.notified().await;
            Ok(())
        }

        async fn stop(&self) -> Result<(), DanmuStreamError> {
            self.0.notify_one();
            Ok(())
        }
    }

    #[tokio::test]
    async fn stop_while_start_and_recv_are_pending() {
        let mut stream = DanmuStream::new(ProviderType::Douyin, "", "1")
            .await
            .unwrap();
        stream.provider = Arc::new(IdleProvider::default());
        let other = stream.clone();
        let mut start = Box::pin(stream.start());
        let mut recv = Box::pin(other.recv());
        assert!(poll!(&mut start).is_pending());
        assert!(poll!(&mut recv).is_pending());

        timeout(Duration::from_secs(1), async {
            other.stop().await.unwrap();
            assert!(recv.await.unwrap().is_none());
            start.await.unwrap();
        })
        .await
        .expect("stop must not wait for start or recv");
    }

    #[tokio::test]
    async fn stop_preserves_queued_messages_before_eof() {
        let stream = DanmuStream::new(ProviderType::Douyin, "", "1")
            .await
            .unwrap();
        let tx = stream.tx.lock().await.clone();
        let event = || {
            DanmuMessageType::Event(crate::LiveEvent::new(
                "douyin",
                "1",
                "like",
                serde_json::Value::Null,
            ))
        };
        tx.send(event()).unwrap();
        stream.stop().await.unwrap();
        assert!(tx.send(event()).is_err());
        assert!(stream.recv().await.unwrap().is_some());
        assert!(stream.recv().await.unwrap().is_none());
    }
}
