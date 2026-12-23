use super::Database;
use super::DatabaseError;
use crate::events::DataChange;

#[derive(Debug, Clone, serde::Serialize, sqlx::FromRow)]
pub struct TaskRow {
    pub id: String,
    #[sqlx(rename = "type")]
    pub task_type: String,
    pub status: String,
    pub message: String,
    pub metadata: String,
    pub created_at: String,
}

impl TaskRow {
    /// Use the caller's event ID so progress, cancellation and durable history
    /// refer to the same task, whether the ID came from the client or server.
    pub(crate) fn pending(
        id: impl Into<String>,
        task_type: &str,
        message: &str,
        metadata: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            task_type: task_type.to_owned(),
            status: "pending".into(),
            message: message.to_owned(),
            metadata: metadata.into(),
            created_at: chrono::Utc::now().to_rfc3339(),
        }
    }
}

impl Database {
    pub async fn generate_task(
        &self,
        task_type: &str,
        message: &str,
        metadata: &str,
    ) -> Result<TaskRow, DatabaseError> {
        let task_id = uuid::Uuid::new_v4().to_string();
        let task = TaskRow::pending(task_id, task_type, message, metadata);

        self.add_task(&task).await?;

        Ok(task)
    }

    pub async fn add_task(&self, task: &TaskRow) -> Result<(), DatabaseError> {
        let _ = sqlx::query(
            "INSERT INTO tasks (id, type, status, message, metadata, created_at) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&task.id)
        .bind(&task.task_type)
        .bind(&task.status)
        .bind(&task.message)
        .bind(&task.metadata)
        .bind(&task.created_at)
        .execute(&self.pool)
        .await?;
        self.notify_change(DataChange::Tasks);
        Ok(())
    }

    pub async fn get_tasks(&self) -> Result<Vec<TaskRow>, DatabaseError> {
        let tasks = sqlx::query_as::<_, TaskRow>("SELECT * FROM tasks")
            .fetch_all(&self.pool)
            .await?;
        Ok(tasks)
    }

    pub async fn get_task(&self, id: &str) -> Result<TaskRow, DatabaseError> {
        let task = sqlx::query_as::<_, TaskRow>("SELECT * FROM tasks WHERE id = $1")
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        Ok(task)
    }

    pub async fn update_task(
        &self,
        id: &str,
        status: &str,
        message: &str,
        metadata: Option<&str>,
    ) -> Result<(), DatabaseError> {
        // A caller may enrich a finished task's metadata, but late progress
        // (including a delayed worker start) must never reopen it.
        let active_only = matches!(status, "pending" | "processing" | "cancelled");
        self.update_task_inner(id, status, message, metadata, active_only)
            .await?;
        Ok(())
    }

    /// Atomically claim cancellation only while a task is pending or processing.
    pub async fn cancel_task_if_active(&self, id: &str) -> Result<bool, DatabaseError> {
        self.finish_active_task(id, "cancelled", "任务取消", None)
            .await
    }

    /// Only the caller that commits the terminal transition may announce it.
    pub async fn finish_active_task(
        &self,
        id: &str,
        status: &str,
        message: &str,
        metadata: Option<&str>,
    ) -> Result<bool, DatabaseError> {
        self.update_task_inner(id, status, message, metadata, true)
            .await
    }

    async fn update_task_inner(
        &self,
        id: &str,
        status: &str,
        message: &str,
        metadata: Option<&str>,
        active_only: bool,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query(
            "UPDATE tasks SET status = $1, message = $2, metadata = COALESCE($3, metadata)
             WHERE id = $4 AND status != 'cancelled' AND (NOT $5 OR status IN ('pending', 'processing'))",
        )
        .bind(status)
        .bind(message)
        .bind(metadata)
        .bind(id)
        .bind(active_only)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Ok(false);
        }

        if status == "processing" {
            self.notify_coalesced_change(DataChange::Tasks);
        } else {
            self.notify_change(DataChange::Tasks);
        }
        Ok(true)
    }

    pub async fn delete_task(&self, id: &str) -> Result<(), DatabaseError> {
        // Deleting history is not cancellation. Keep the worker's row until its
        // terminal transition commits, regardless of which client requests deletion.
        let removed = sqlx::query(
            "DELETE FROM tasks WHERE id = $1
             AND lower(status) IN ('success', 'completed', 'failed', 'error', 'cancelled', 'unconfirmed')",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        if removed.rows_affected() > 0 {
            self.notify_change(DataChange::Tasks);
        } else if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM tasks WHERE id = $1)")
            .bind(id)
            .fetch_one(&self.pool)
            .await?
        {
            return Err(DatabaseError::TaskNotFinished);
        }
        Ok(())
    }

    pub async fn finish_pending_tasks(&self) -> Result<(), DatabaseError> {
        // An interrupted task may already have submitted or saved a BV.
        // Resolve these before the generic failure sweep, even if startup
        // itself was interrupted before the uploads were recovered.
        sqlx::query(
            "UPDATE tasks AS t SET
                status = CASE u.status WHEN 'posted' THEN 'success' ELSE 'unconfirmed' END,
                message = CASE u.status WHEN 'posted' THEN '投稿成功：' || u.bvid ELSE ? END
             FROM uploads AS u
             WHERE t.type IN ('upload','upload_procedure') AND t.status IN ('pending','processing')
               AND u.id = CASE WHEN json_valid(t.metadata) THEN json_extract(t.metadata,'$.upload_id') END
               AND u.status IN ('submitting','unconfirmed','posted')",
        )
        .bind(super::upload::UNCONFIRMED)
        .execute(&self.pool)
        .await?;
        let _ = sqlx::query(
            "UPDATE tasks SET status = 'failed' WHERE status = 'pending' or status = 'processing'",
        )
        .execute(&self.pool)
        .await?;
        self.notify_change(DataChange::Tasks);
        Ok(())
    }
}
