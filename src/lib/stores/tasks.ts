import { readable, writable } from "svelte/store";
import type { TaskRow } from "../db";
import { keepEventSubscription } from "../event-subscription";
import type { ProgressUpdate } from "../interface";
import { invoke, listen } from "../invoker";
import { createStateRefresh, watchStateChanges } from "../state-refresh";
import { mergeActiveTasks, type ActiveTask } from "../task-progress";

/** Tasks started here that the backend has not listed yet. */
const announced = writable<TaskRow[]>([]);
/** Tasks cancelled from the task center, so whoever started them can stay silent. */
const cancelled = new Set<string>();
/** Settled announcements, keyed to the number of snapshots started before settling. */
const settled = new Map<string, number>();
let snapshotsStarted = 0;
/** Requests a backend snapshot while the feed runs. */
let snapshot: (() => Promise<void>) | null = null;

export const taskCenter = writable<{ open: boolean; highlight: string | null }>({
  open: false,
  highlight: null,
});

/**
 * Every pending or processing backend task, newest first, with live progress.
 * The feed runs while anything is subscribed.
 */
export const activeTasks = readable<ActiveTask[]>([], (set) => {
  let rows: TaskRow[] = [];
  let pending: TaskRow[] = [];
  let active: TaskRow[] = [];
  const updates = new Map<string, ProgressUpdate>();
  const feed = new AbortController();
  const stopProgress = new Map<string, () => void>();

  function publish() {
    set(active.map((task) => ({ ...task, update: updates.get(task.id) ?? null })));
  }

  // Progress changes payloads, not membership or ordering.
  function syncActiveTasks() {
    active = mergeActiveTasks(rows, pending);
    const ids = new Set(active.map((task) => task.id));
    for (const [id, stop] of stopProgress) {
      if (ids.has(id)) continue;
      stop();
      stopProgress.delete(id);
      updates.delete(id);
    }
    for (const id of ids) {
      if (stopProgress.has(id)) continue;
      const stop = keepEventSubscription(
        (signal) => listen(`progress-update:${id}`, (event) => {
          if (signal.aborted) return;
          updates.set(id, event.payload);
          publish();
        }, undefined, signal),
        feed.signal,
        (error) => console.error(`订阅任务 ${id} 进度失败:`, error),
      );
      stopProgress.set(id, stop);
    }
    publish();
  }

  const refresh = createStateRefresh(async () => {
    const started = ++snapshotsStarted;
    const all = await invoke<TaskRow[]>("get_tasks");
    // The last subscriber may have left and a new feed started during the RPC.
    if (feed.signal.aborted) return;
    rows = all;
    const listed = new Set(all.map((task) => task.id));
    // Only a snapshot that began after settling can tell whether the backend
    // ever recorded the task.
    const isReplaced = (id: string) => listed.has(id) || (settled.get(id) ?? Infinity) < started;
    const replaced = new Set(pending.map((task) => task.id).filter(isReplaced));
    for (const id of settled.keys()) if (isReplaced(id)) settled.delete(id);
    if (replaced.size > 0) {
      announced.update((tasks) => tasks.filter((task) => !replaced.has(task.id)));
    }
    syncActiveTasks();
  });
  snapshot = () => refresh.run();
  const stopWatching = watchStateChanges(refresh, ["tasks-changed"]);
  const stopAnnounced = announced.subscribe((tasks) => {
    pending = tasks;
    syncActiveTasks();
  });

  return () => {
    snapshot = null;
    feed.abort();
    stopWatching();
    stopAnnounced();
    stopProgress.clear();
  };
});

/** Show a task immediately, before the backend has recorded it. */
export function announceTask(task: Pick<TaskRow, "id" | "task_type" | "metadata">) {
  announced.update((tasks) => [
    ...tasks,
    { ...task, status: "pending", message: "", created_at: new Date().toISOString() },
  ]);
}

/**
 * Forget local bookkeeping once the caller has the task's result. A task that
 * is still queued keeps showing until the backend lists it.
 */
export function settleTask(id: string) {
  cancelled.delete(id);
  if (!snapshot) {
    announced.update((tasks) => tasks.filter((task) => task.id !== id));
    return;
  }
  settled.set(id, snapshotsStarted);
  void snapshot();
}

export function wasCancelled(id: string) {
  return cancelled.has(id);
}

export async function cancelTask(id: string) {
  cancelled.add(id);
  try {
    await invoke("cancel", { eventId: id });
  } catch (error) {
    cancelled.delete(id);
    throw error;
  }
}

export function openTaskCenter(highlight: string | null = null) {
  taskCenter.set({ open: true, highlight });
}

export function closeTaskCenter() {
  taskCenter.set({ open: false, highlight: null });
}
