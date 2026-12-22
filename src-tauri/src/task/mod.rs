use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{interval, Duration};

/// Task execution function type
pub type TaskFn = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'static>>;

/// Task status enumeration
#[derive(Debug, Clone, PartialEq)]
pub enum TaskStatus {
    Pending,
    Running,
    Completed,
    Failed(String),
    Cancelled,
}

/// Task priority levels
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[allow(dead_code)]
pub enum TaskPriority {
    Low = 0,
    Normal = 1,
    High = 2,
    Critical = 3,
}

/// Represents a single task
pub struct Task {
    pub task_id: String,
    pub priority: TaskPriority,
    task_fn: TaskFn,
}

impl Task {
    pub fn new<F>(task_id: String, priority: TaskPriority, task_fn: F) -> Self
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        Task {
            task_id,
            priority,
            task_fn: Box::pin(task_fn),
        }
    }

    pub fn new_with_default_priority<F>(task_id: String, task_fn: F) -> Self
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        Self::new(task_id, TaskPriority::Normal, task_fn)
    }
}

/// Task manager configuration
#[derive(Debug, Clone)]
pub struct TaskManagerConfig {
    /// Maximum number of tasks that can run concurrently
    pub max_concurrent_tasks: usize,
    /// Interval for checking the queue (in milliseconds)
    pub check_interval_ms: u64,
    /// Maximum queue size (0 = unlimited)
    pub max_queue_size: usize,
}

impl Default for TaskManagerConfig {
    fn default() -> Self {
        TaskManagerConfig {
            max_concurrent_tasks: 1,
            check_interval_ms: 1000,
            max_queue_size: 20,
        }
    }
}

struct RunningTask {
    abort: AbortHandle,
    // Filled only when a cancellation claim wins. The supervisor signals
    // after the worker has exited and its slot and status have been updated.
    cancelled: Option<oneshot::Sender<()>>,
}

const RECENT_TASK_LIMIT: usize = 128;

#[derive(Default)]
struct SchedulerState {
    queue: VecDeque<Task>,
    running: HashMap<String, RunningTask>,
    claiming: HashSet<String>,
    // SQLite owns durable history. Keep only recent outcomes for diagnostics.
    recent: VecDeque<(String, TaskStatus)>,
}

impl SchedulerState {
    fn record(&mut self, id: String, status: TaskStatus) {
        self.recent.retain(|(key, _)| *key != id);
        if self.recent.len() == RECENT_TASK_LIMIT {
            self.recent.pop_front();
        }
        self.recent.push_back((id, status));
    }

    fn is_active(&self, id: &str) -> bool {
        self.running.contains_key(id) || self.queue.iter().any(|task| task.task_id == id)
    }
}

// Reserve just this ID across the external claim, including if the caller
// errors or drops its future. No mutex guard crosses an await.
struct Claim<'a> {
    state: &'a Mutex<SchedulerState>,
    id: &'a str,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.state.lock().unwrap().claiming.remove(self.id);
    }
}

pub struct TaskManager {
    config: TaskManagerConfig,
    state: Arc<Mutex<SchedulerState>>,
    scheduler_handle: Option<JoinHandle<()>>,
    shutdown_tx: Option<tokio::sync::broadcast::Sender<()>>,
}

impl TaskManager {
    /// Create a new task manager with default configuration
    pub fn new() -> Self {
        Self::with_config(TaskManagerConfig::default())
    }

    /// Create a new task manager with custom configuration
    pub fn with_config(config: TaskManagerConfig) -> Self {
        TaskManager {
            config,
            state: Arc::default(),
            scheduler_handle: None,
            shutdown_tx: None,
        }
    }

    /// Start the task manager's scheduler
    pub fn start(&mut self) {
        let (shutdown_tx, _) = tokio::sync::broadcast::channel(1);
        self.shutdown_tx = Some(shutdown_tx.clone());

        let state = Arc::clone(&self.state);
        let config = self.config.clone();
        let mut shutdown_rx = shutdown_tx.subscribe();

        let handle = tokio::spawn(async move {
            let mut check_interval = interval(Duration::from_millis(config.check_interval_ms));

            loop {
                tokio::select! {
                    _ = check_interval.tick() => {
                        Self::process_queue(&state, config.max_concurrent_tasks);
                    }
                    _ = shutdown_rx.recv() => {
                        break;
                    }
                }
            }
        });

        self.scheduler_handle = Some(handle);
    }

    /// Stop the task manager's scheduler
    #[allow(dead_code)]
    pub async fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }

        if let Some(handle) = self.scheduler_handle.take() {
            let _ = handle.await;
        }

        // Cancel all running tasks
        for task in self.state.lock().unwrap().running.values() {
            task.abort.abort();
        }
    }

    /// Submit a normal-priority job after its task row has been inserted.
    /// Rejected jobs have no worker to close the row. Only fail it if another
    /// caller hasn't already committed a terminal result.
    pub(crate) fn enqueue_recorded<'a>(
        &'a self,
        db: &'a crate::database::Database,
        task_id: &'a str,
        failure_prefix: &'a str,
        job: impl Future<Output = Result<(), String>> + Send + 'static,
    ) -> impl Future<Output = Result<(), String>> + 'a {
        // Box the job before constructing the submission future. Otherwise the
        // entire export worker becomes part of the caller's async stack frame.
        let task = Task::new_with_default_priority(task_id.to_owned(), job);
        async move {
            if let Err(error) = self.add_task(task).await {
                let message = format!("{failure_prefix}: {error}");
                db.finish_active_task(task_id, "failed", &message, None)
                    .await?;
                return Err(error);
            }
            Ok(())
        }
    }

    /// Add a task to the queue
    pub async fn add_task(&self, task: Task) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.is_active(&task.task_id) || state.claiming.contains(&task.task_id) {
            return Err("Task already exists".to_string());
        }

        if self.config.max_queue_size > 0 && state.queue.len() >= self.config.max_queue_size {
            return Err("Queue is full".to_string());
        }

        // Insert task based on priority
        let insert_pos = state
            .queue
            .iter()
            .position(|t| t.priority < task.priority)
            .unwrap_or(state.queue.len());
        state.recent.retain(|(id, _)| *id != task.task_id);
        state.queue.insert(insert_pos, task);

        Ok(())
    }

    /// Cancel a task by ID
    #[allow(dead_code)]
    pub async fn cancel_task(&self, task_id: &str) -> Result<(), String> {
        self.cancel_task_if(task_id, async { Ok(true) })
            .await
            .map(|_| ())
    }

    /// Claim persisted cancellation before aborting a worker. A completed task
    /// may still have a running handle while its scheduler wrapper is finishing.
    pub async fn cancel_task_if<F>(&self, task_id: &str, claim: F) -> Result<bool, String>
    where
        F: Future<Output = Result<bool, String>> + Send,
    {
        let _reservation = {
            let mut state = self.state.lock().unwrap();
            if !state.is_active(task_id) {
                return Err("Task not found".to_string());
            }
            if !state.claiming.insert(task_id.to_owned()) {
                return Err("Task cancellation already in progress".to_string());
            }
            Claim {
                state: &self.state,
                id: task_id,
            }
        };
        if !claim.await? {
            return Ok(false);
        }
        let (queued, stopped) = {
            let mut state = self.state.lock().unwrap();
            if let Some(worker) = state.running.get_mut(task_id) {
                let (tx, rx) = oneshot::channel();
                worker.cancelled = Some(tx);
                worker.abort.abort();
                (None, Some(rx))
            } else {
                // A running worker can finish during the SQLite claim. Its ID
                // cannot be reused until we publish the winning outcome.
                let queued = state
                    .queue
                    .iter()
                    .position(|t| t.task_id == task_id)
                    .and_then(|pos| state.queue.remove(pos));
                state.record(task_id.to_owned(), TaskStatus::Cancelled);
                (queued, None)
            }
        };
        drop(queued); // release captured resources outside the scheduler lock
        if let Some(stopped) = stopped {
            stopped
                .await
                .map_err(|e| format!("Task supervisor stopped: {e}"))?;
        }
        Ok(true)
    }

    /// Get the status of a task
    #[allow(dead_code)]
    pub async fn get_task_status(&self, task_id: &str) -> Option<TaskStatus> {
        let state = self.state.lock().unwrap();
        if state.running.contains_key(task_id) {
            Some(TaskStatus::Running)
        } else if state.queue.iter().any(|task| task.task_id == task_id) {
            Some(TaskStatus::Pending)
        } else {
            state
                .recent
                .iter()
                .find(|(id, _)| id == task_id)
                .map(|(_, status)| status.clone())
        }
    }

    /// Get the number of tasks in queue
    #[allow(dead_code)]
    pub async fn queue_size(&self) -> usize {
        self.state.lock().unwrap().queue.len()
    }

    /// Get the number of running tasks
    #[allow(dead_code)]
    pub async fn running_count(&self) -> usize {
        self.state.lock().unwrap().running.len()
    }

    /// Process the queue and start tasks if slots are available
    fn process_queue(shared: &Arc<Mutex<SchedulerState>>, max_concurrent: usize) {
        let mut state = shared.lock().unwrap();
        if state.running.len() >= max_concurrent {
            return;
        }

        let Some(pos) = state
            .queue
            .iter()
            .position(|t| !state.claiming.contains(&t.task_id))
        else {
            return;
        };
        let task = state.queue.remove(pos).unwrap();
        let id = task.task_id;
        let worker = tokio::spawn(task.task_fn);
        state.running.insert(
            id.clone(),
            RunningTask {
                abort: worker.abort_handle(),
                cancelled: None,
            },
        );
        let shared = shared.clone();
        tokio::spawn(async move {
            let outcome = match worker.await {
                Ok(Ok(())) => TaskStatus::Completed,
                Ok(Err(e)) => TaskStatus::Failed(e),
                Err(e) if e.is_cancelled() => TaskStatus::Cancelled,
                Err(e) => TaskStatus::Failed(e.to_string()),
            };
            let mut state = shared.lock().unwrap();
            let worker = state.running.remove(&id).expect("registered worker");
            if let Some(stopped) = worker.cancelled {
                state.record(id, TaskStatus::Cancelled);
                let _ = stopped.send(());
            } else {
                state.record(id, outcome);
            }
        });
    }
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TaskManager {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::{mpsc, oneshot};
    use tokio::time::{sleep, timeout};

    fn fast_manager(max_queue_size: usize) -> TaskManager {
        TaskManager::with_config(TaskManagerConfig {
            max_concurrent_tasks: 1,
            check_interval_ms: 5,
            max_queue_size,
        })
    }

    fn ready_task(id: &str) -> Task {
        Task::new(id.into(), TaskPriority::Normal, async { Ok(()) })
    }

    #[tokio::test]
    async fn pending_claim_reserves_only_its_target() {
        let mut manager = fast_manager(20);
        let (ran_tx, ran_rx) = oneshot::channel();
        manager
            .add_task(Task::new("held".into(), TaskPriority::High, async move {
                ran_tx.send(()).unwrap();
                Ok(())
            }))
            .await
            .unwrap();
        manager.start();
        let mut cancel = Box::pin(manager.cancel_task_if("held", std::future::pending()));
        assert!(futures::poll!(&mut cancel).is_pending());

        // Submission, cancellation, and scheduling of other IDs keep working.
        timeout(Duration::from_secs(1), async {
            manager.add_task(ready_task("other")).await.unwrap();
            manager.cancel_task("other").await.unwrap();
            let (tx, rx) = oneshot::channel();
            manager
                .add_task(Task::new("next".into(), TaskPriority::Normal, async move {
                    tx.send(()).unwrap();
                    Ok(())
                }))
                .await
                .unwrap();
            rx.await.unwrap();
        })
        .await
        .unwrap();
        assert_eq!(
            manager.get_task_status("held").await,
            Some(TaskStatus::Pending)
        );

        drop(cancel);
        assert_eq!(
            manager
                .cancel_task_if("held", async { Err("busy".into()) })
                .await,
            Err("busy".into())
        );
        assert!(!manager
            .cancel_task_if("held", async { Ok(false) })
            .await
            .unwrap());
        timeout(Duration::from_secs(1), ran_rx)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn abort_wait_keeps_the_slot_but_not_the_scheduler_lock() {
        let mut manager = fast_manager(20);
        let (started, running) = oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        manager
            .add_task(Task::new("slow".into(), TaskPriority::Normal, async move {
                started.send(()).unwrap();
                // Simulate a worker that cannot observe abort until this poll exits.
                blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok(())
            }))
            .await
            .unwrap();
        manager.start();
        timeout(Duration::from_secs(1), running)
            .await
            .unwrap()
            .unwrap();
        let mut cancel = Box::pin(manager.cancel_task("slow"));
        assert!(futures::poll!(&mut cancel).is_pending());
        timeout(Duration::from_secs(1), async {
            manager.add_task(ready_task("other")).await.unwrap();
            manager.cancel_task("other").await.unwrap();
        })
        .await
        .unwrap();
        assert_eq!(manager.running_count().await, 1);
        assert!(manager.add_task(ready_task("slow")).await.is_err());
        release.send(()).unwrap();
        timeout(Duration::from_secs(1), cancel)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            manager.get_task_status("slow").await,
            Some(TaskStatus::Cancelled)
        );
        manager.add_task(ready_task("slow")).await.unwrap();
    }

    #[tokio::test]
    async fn completing_during_a_claim_cannot_cancel_a_replacement() {
        let mut manager = fast_manager(20);
        let (started, running) = oneshot::channel();
        let (finish, release) = oneshot::channel();
        manager
            .add_task(Task::new("job".into(), TaskPriority::Normal, async move {
                started.send(()).unwrap();
                release.await.unwrap();
                Ok(())
            }))
            .await
            .unwrap();
        manager.start();
        timeout(Duration::from_secs(1), running)
            .await
            .unwrap()
            .unwrap();
        let (claim_tx, claim_rx) = oneshot::channel();
        let mut cancel = Box::pin(manager.cancel_task_if("job", async { claim_rx.await.unwrap() }));
        assert!(futures::poll!(&mut cancel).is_pending());
        finish.send(()).unwrap();
        timeout(Duration::from_secs(1), async {
            while manager.running_count().await != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(manager.add_task(ready_task("job")).await.is_err());
        claim_tx.send(Ok(true)).unwrap();
        assert!(cancel.await.unwrap());
        assert_eq!(
            manager.get_task_status("job").await,
            Some(TaskStatus::Cancelled)
        );
        manager.add_task(ready_task("job")).await.unwrap();
        assert_eq!(
            manager.get_task_status("job").await,
            Some(TaskStatus::Pending)
        );
    }

    #[tokio::test]
    async fn panic_records_failure_releases_slot_and_allows_retry() {
        let mut manager = fast_manager(20);
        manager
            .add_task(Task::new("panic".into(), TaskPriority::Normal, async {
                panic!("test panic")
            }))
            .await
            .unwrap();
        manager.start();
        timeout(Duration::from_secs(1), async {
            loop {
                if let Some(TaskStatus::Failed(message)) = manager.get_task_status("panic").await {
                    assert!(message.contains("test panic"));
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(manager.running_count().await, 0);
        manager.add_task(ready_task("panic")).await.unwrap();
    }

    #[tokio::test]
    async fn only_recent_terminal_statuses_are_retained() {
        let manager = fast_manager(20);
        manager.add_task(ready_task("pending")).await.unwrap();
        for index in 0..=RECENT_TASK_LIMIT {
            let id = index.to_string();
            manager.add_task(ready_task(&id)).await.unwrap();
            manager.cancel_task(&id).await.unwrap();
        }
        assert_eq!(manager.get_task_status("0").await, None);
        assert_eq!(
            manager.get_task_status("1").await,
            Some(TaskStatus::Cancelled)
        );
        assert_eq!(
            manager.get_task_status("pending").await,
            Some(TaskStatus::Pending)
        );
    }

    #[tokio::test]
    async fn serial_fifo_and_pending_cancellation() {
        let mut manager = fast_manager(20);
        let (events_tx, mut events) = mpsc::unbounded_channel();
        let (release_tx, release_rx) = oneshot::channel();
        let first_tx = events_tx.clone();
        manager
            .add_task(Task::new(
                "first".into(),
                TaskPriority::Normal,
                async move {
                    first_tx.send("first started").unwrap();
                    let _ = release_rx.await;
                    first_tx.send("first finished").unwrap();
                    Ok(())
                },
            ))
            .await
            .unwrap();
        for id in ["second", "cancel-pending", "third"] {
            let tx = events_tx.clone();
            manager
                .add_task(Task::new(id.into(), TaskPriority::Normal, async move {
                    tx.send(id).unwrap();
                    Ok(())
                }))
                .await
                .unwrap();
        }
        manager.start();
        assert_eq!(
            timeout(Duration::from_secs(1), events.recv())
                .await
                .unwrap(),
            Some("first started")
        );
        assert_eq!(manager.running_count().await, 1);
        assert_eq!(manager.queue_size().await, 3);
        manager.cancel_task("cancel-pending").await.unwrap();
        assert_eq!(
            manager.get_task_status("cancel-pending").await,
            Some(TaskStatus::Cancelled)
        );
        assert!(timeout(Duration::from_millis(25), events.recv())
            .await
            .is_err());
        release_tx.send(()).unwrap();
        for expected in ["first finished", "second", "third"] {
            assert_eq!(
                timeout(Duration::from_secs(1), events.recv())
                    .await
                    .unwrap(),
                Some(expected)
            );
        }
        manager.stop().await;
    }

    #[tokio::test]
    async fn cancellation_waits_for_worker_drop_and_next_job_runs() {
        let mut manager = fast_manager(20);
        let (started_tx, started_rx) = oneshot::channel();
        let (dropped_tx, mut dropped_rx) = oneshot::channel();
        let (next_tx, next_rx) = oneshot::channel();
        struct DropSignal(Option<oneshot::Sender<()>>);
        impl Drop for DropSignal {
            fn drop(&mut self) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(());
                }
            }
        }
        manager
            .add_task(Task::new(
                "running".into(),
                TaskPriority::Normal,
                async move {
                    let _guard = DropSignal(Some(dropped_tx));
                    let _ = started_tx.send(());
                    std::future::pending::<()>().await;
                    Ok(())
                },
            ))
            .await
            .unwrap();
        manager
            .add_task(Task::new("next".into(), TaskPriority::Normal, async move {
                let _ = next_tx.send(());
                Ok(())
            }))
            .await
            .unwrap();
        manager.start();
        timeout(Duration::from_secs(1), started_rx)
            .await
            .unwrap()
            .unwrap();
        manager.cancel_task("running").await.unwrap();
        // Cancellation must not return before owned resources are released.
        assert_eq!(dropped_rx.try_recv(), Ok(()));
        timeout(Duration::from_secs(1), next_rx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            manager.get_task_status("running").await,
            Some(TaskStatus::Cancelled)
        );
        manager.stop().await;
    }

    #[tokio::test]
    async fn full_queue_and_duplicate_ids_are_rejected_without_losing_jobs() {
        let manager = fast_manager(1);
        manager
            .add_task(Task::new("first".into(), TaskPriority::Normal, async {
                Ok(())
            }))
            .await
            .unwrap();
        assert_eq!(
            manager
                .add_task(Task::new("first".into(), TaskPriority::Normal, async {
                    Ok(())
                }))
                .await
                .unwrap_err(),
            "Task already exists"
        );
        assert_eq!(
            manager
                .add_task(Task::new("second".into(), TaskPriority::Normal, async {
                    Ok(())
                }))
                .await
                .unwrap_err(),
            "Queue is full"
        );
        assert_eq!(manager.queue_size().await, 1);
        manager.cancel_task("first").await.unwrap();
        manager
            .add_task(Task::new("second".into(), TaskPriority::Normal, async {
                Ok(())
            }))
            .await
            .unwrap();
        assert_eq!(manager.queue_size().await, 1);
    }

    #[tokio::test]
    async fn test_task_manager_basic() {
        let mut manager = TaskManager::new();
        manager.start();

        let task = Task::new("test-1".to_string(), TaskPriority::Normal, async {
            sleep(Duration::from_millis(100)).await;
            Ok(())
        });

        manager.add_task(task).await.unwrap();
        sleep(Duration::from_millis(200)).await;

        let status = manager.get_task_status("test-1").await;
        assert_eq!(status, Some(TaskStatus::Completed));

        manager.stop().await;
    }

    #[tokio::test]
    async fn test_task_cancellation() {
        let mut manager = TaskManager::new();
        manager.start();

        let task = Task::new("test-cancel".to_string(), TaskPriority::Normal, async {
            sleep(Duration::from_secs(10)).await;
            Ok(())
        });

        manager.add_task(task).await.unwrap();
        sleep(Duration::from_millis(100)).await;

        manager.cancel_task("test-cancel").await.unwrap();
        let status = manager.get_task_status("test-cancel").await;
        assert_eq!(status, Some(TaskStatus::Cancelled));

        manager.stop().await;
    }

    #[tokio::test]
    async fn test_task_priority() {
        let mut manager = TaskManager::with_config(TaskManagerConfig {
            max_concurrent_tasks: 1,
            check_interval_ms: 100,
            max_queue_size: 10,
        });
        manager.start();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let low_tx = tx.clone();

        // Add low priority task
        let task1 = Task::new("low".to_string(), TaskPriority::Low, async move {
            low_tx.send("low").unwrap();
            Ok(())
        });

        // Add high priority task
        let task2 = Task::new("high".to_string(), TaskPriority::High, async move {
            tx.send("high").unwrap();
            Ok(())
        });

        manager.add_task(task1).await.unwrap();
        manager.add_task(task2).await.unwrap();

        assert_eq!(
            timeout(Duration::from_secs(1), rx.recv()).await.unwrap(),
            Some("high")
        );
        assert_eq!(
            timeout(Duration::from_secs(1), rx.recv()).await.unwrap(),
            Some("low")
        );

        manager.stop().await;
    }
}
