<script lang="ts">
  import type { Snippet } from "svelte";
  import { trapFocus } from "../focus-trap";
  import DeleteConfirmActions from "./DeleteConfirmActions.svelte";

  interface Props {
    /** Id of the confirmation heading, referenced by the dialog. */
    titleId: string;
    onconfirm: () => Promise<void>;
    oncancel: () => void;
    children: Snippet;
  }

  let { titleId, onconfirm, oncancel, children }: Props = $props();
</script>

<div class="ui-modal-backdrop">
  <div
    use:trapFocus
    class="ui-modal w-[400px] max-w-full"
    role="dialog"
    aria-modal="true"
    aria-labelledby={titleId}
    tabindex="-1"
  >
    <div class="space-y-4 p-6">
      <div class="space-y-2 text-center">
        <h3 id={titleId} class="text-[14px] font-semibold text-fg">确认删除</h3>
        {@render children()}
      </div>
      <DeleteConfirmActions {oncancel} {onconfirm} />
    </div>
  </div>
</div>
