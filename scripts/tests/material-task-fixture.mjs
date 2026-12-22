import { loadLibModule } from "./ts-module-fixture.mjs";

/** Exercise the real task lifecycle, with controllable backend completions. */
export async function materialTaskFixture() {
  const announced = [], opened = [], settled = [], requests = [];
  const cancelled = new Set();
  let nextId = 0;
  const api = await loadLibModule("material-task", [], {
    "./interface": {
      generateEventId: () => `clip-${++nextId}`,
      generateMaterials(eventId, params, createProject, merge) {
        const result = Promise.withResolvers();
        requests.push({ eventId, params, createProject, merge, ...result });
        return result.promise;
      },
    },
    "./stores/tasks": {
      announceTask: task => announced.push(task),
      openTaskCenter: id => opened.push(id),
      settleTask(id) {
        cancelled.delete(id);
        settled.push(id);
      },
      wasCancelled: id => cancelled.has(id),
    },
  });
  return { api, announced, opened, settled, requests, cancelled };
}
