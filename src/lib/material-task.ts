import { generateEventId, generateMaterials, type ClipRangeParams, type GeneratedMaterials } from "./interface";
import { announceTask, openTaskCenter, settleTask, wasCancelled } from "./stores/tasks";

interface MaterialTaskOptions {
  createProject: boolean;
  merge: boolean;
  onGenerated: (result: GeneratedMaterials) => void;
  onFailed: (message: string) => void;
  onCancelled?: () => void;
}

/** Track one material request. The caller owns its UI and any surrounding batch. */
export async function runMaterialTask(params: ClipRangeParams, options: MaterialTaskOptions) {
  const { createProject, merge } = options;
  const eventId = generateEventId();
  announceTask({
    id: eventId,
    task_type: "generate_materials",
    metadata: JSON.stringify({
      params: { ...params, cover: "" },
      create_project: createProject,
      merge,
    }),
  });
  try {
    openTaskCenter(eventId);
    const result = await generateMaterials(eventId, params, createProject, merge);
    options.onGenerated(result);
  } catch (error) {
    const message = String(error);
    // settleTask clears local cancellations. Other windows' cancellations arrive
    // as backend errors with different desktop and web invoke prefixes.
    if (wasCancelled(eventId) || message.endsWith("任务已取消")) {
      options.onCancelled?.();
    } else {
      options.onFailed(message);
    }
  } finally {
    settleTask(eventId);
  }
}
