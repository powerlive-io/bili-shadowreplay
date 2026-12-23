import { SvelteSet } from "svelte/reactivity";

export function createNoteEditor(
  write: (id: number, note: string) => Promise<void>,
  onError: (error: unknown) => void,
) {
  let draft = $state<{ id: number; title: string; text: string } | null>(null);
  const saving = new SvelteSet<number>();

  async function save() {
    const current = draft;
    if (!current || saving.has(current.id)) return;
    const { id, text } = current;
    saving.add(id);
    try {
      await write(id, text);
      // Reopening even the same row creates a different editing session.
      if (draft === current && current.text === text) draft = null;
    } catch (error) {
      onError(error);
    } finally {
      saving.delete(id);
    }
  }

  function onkeydown(event: KeyboardEvent) {
    if (event.key !== "Enter" || !(event.metaKey || event.ctrlKey)) return;
    event.preventDefault();
    void save();
  }

  return {
    get draft() { return draft; },
    get busy() { return draft !== null && saving.has(draft.id); },
    open(id: number, title: string, text: string) { draft = { id, title, text }; },
    close() { draft = null; },
    onkeydown,
    save,
  };
}
