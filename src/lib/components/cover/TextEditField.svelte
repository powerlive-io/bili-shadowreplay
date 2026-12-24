<script lang="ts">
  import { onMount } from "svelte";
  import { fontFamily, layoutCard, layoutText, LINE_HEIGHT, textEmphasisIndex, type TextElement } from "../../cover-elements";
  import { measure } from "./render";

  // Edits a text in place over the stage, styled like the drawn text. Mount it
  // anew for each text edited.

  interface Props {
    text: TextElement;
    /** CSS pixels per element-space pixel. */
    unit: number;
    /** The text's center on the stage, in CSS pixels. */
    left: number;
    top: number;
    selectAll?: boolean;
    onInput: (content: string) => void;
    /** Editing ends: the field lost focus, or Escape or ⌘/Ctrl+Enter was pressed. */
    onDone: (byKey: boolean) => void;
  }

  let { text, unit, left, top, selectAll = false, onInput, onDone }: Props = $props();
  let field: HTMLDivElement;
  let card = $derived(text.card ? layoutCard(text, measure) : null);
  let layout = $derived(card?.title ?? layoutText(text, measure));

  const read = () => field.innerText.replace(/\r/g, "").replace(/\n$/, "");

  // Keep the editable DOM entirely under the browser's control, especially
  // during IME composition. Ranges may span more than one text node.
  const highlightName = "cover-emphasis";
  let range: Range | undefined;
  function clearHighlight() {
    if (!range) return;
    const highlight = CSS.highlights.get(highlightName);
    highlight?.delete(range);
    if (!highlight?.size) CSS.highlights.delete(highlightName);
    range = undefined;
  }

  function highlight(content: string) {
    clearHighlight();
    const start = textEmphasisIndex(content, text.emphasis);
    if (card || start < 0 || !globalThis.CSS?.highlights) return;
    const end = start + text.emphasis.phrase.length;
    const nodes = document.createTreeWalker(field, NodeFilter.SHOW_TEXT);
    const selection = document.createRange();
    let offset = 0;
    for (let node = nodes.nextNode(); node; node = nodes.nextNode()) {
      const next = offset + node.textContent.length;
      if (offset <= start && start < next) selection.setStart(node, start - offset);
      if (end <= next) {
        selection.setEnd(node, end - offset);
        range = selection;
        const highlight = CSS.highlights.get(highlightName) ?? new Highlight();
        highlight.add(range);
        CSS.highlights.set(highlightName, highlight);
        return;
      }
      offset = next;
    }
  }

  function input() {
    const content = read();
    highlight(content);
    onInput(content);
  }

  /**
   * What the field reads now, with any IME composition in progress, for an
   * edit ended from outside the field before an input event reports it.
   */
  export function content(): string {
    return read();
  }

  onMount(() => {
    try {
      field.contentEditable = "plaintext-only";
    } catch {
      // Older engines reject it; innerText still reads plain text.
      field.contentEditable = "true";
    }
    field.textContent = text.content;
    highlight(text.content);
    field.focus();
    const range = document.createRange();
    range.selectNodeContents(field);
    if (!selectAll) range.collapse(false);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    return clearHighlight;
  });

  /** Report what the field reads as editing ends, should an input event have gone missing. */
  function done(byKey: boolean) {
    onInput(read());
    onDone(byKey);
  }

  function handleKeydown(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === "Escape" || (event.key === "Enter" && (event.metaKey || event.ctrlKey))) {
      // Leave editing, not the editor.
      event.preventDefault();
      event.stopPropagation();
      done(true);
    }
  }
</script>

<!-- Typing and selecting stay inside the field. -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="absolute"
  style:left="{left}px"
  style:top="{top}px"
  style:transform="translate(-50%, -50%) rotate({text.rotation}deg)"
  style:width={card ? `${card.width * unit}px` : undefined}
  style:height={card ? `${card.height * unit}px` : undefined}
  onpointerdown={(event) => event.stopPropagation()}
  ondblclick={(event) => event.stopPropagation()}
>
  {#if card}
    <svg class="absolute inset-0" viewBox="0 0 {card.width} {card.height}" width="100%" height="100%" aria-hidden="true">
      {#each card.plates as plate}
        <rect x={plate.x} y={plate.y} width={plate.width} height={plate.height} rx={plate.radius} fill={plate.fill} />
      {/each}
      {#if card.mark}
        <path transform="translate({card.mark.x} {card.mark.y}) scale({card.mark.size / 24})"
          fill={card.mark.fill} d={card.mark.path} />
      {/if}
    </svg>
    <span class="absolute whitespace-pre font-normal" style:font-family={fontFamily(text.font)}
      style:font-size="{card.detailSize * unit}px" style:color={card.detailFill}
      style:left="{card.x * unit}px" style:top="{card.detailTop * unit}px"
      style:line-height="{card.detailHeight * unit}px">{card.detail}</span>
  {/if}
  <div
    bind:this={field}
    contenteditable="plaintext-only"
    role="textbox"
    tabindex="0"
    aria-multiline="true"
    aria-label="文字内容"
    spellcheck="false"
    class="edit-field"
    style="-webkit-text-stroke: {text.stroke ? `${text.strokeWidth * text.fontSize * 2 * unit}px ${text.stroke}` : '0'}"
    style:font-family={fontFamily(text.font)}
    style:font-weight={text.bold ? "bold" : "normal"}
    style:font-size="{text.fontSize * unit}px"
    style:line-height={LINE_HEIGHT}
    style:color={text.fill}
    style:text-align={text.align}
    style:position={card ? "absolute" : undefined}
    style:letter-spacing="{layout.tracking * unit}px"
    style:--emphasis-color={text.emphasis?.color}
    style:left={card ? `${card.x * unit}px` : undefined}
    style:top={card ? `${card.top * unit}px` : undefined}
    style:padding={card ? "0" : `${layout.padY * unit}px ${layout.padX * unit}px`}
    style:background={card ? "transparent" : text.background ?? "transparent"}
    style:border-radius="{text.fontSize * 0.18 * unit}px"
    oninput={input}
    oncompositionend={input}
    onkeydown={handleKeydown}
    onblur={() => done(false)}
  ></div>
</div>

<style>
  .edit-field::highlight(cover-emphasis) {
    color: var(--emphasis-color);
  }

  .edit-field {
    min-width: 0.6em;
    white-space: pre;
    outline: 1.5px dashed rgb(var(--c-accent));
    outline-offset: 2px;
    paint-order: stroke fill;
    cursor: text;
    user-select: text;
    -webkit-user-select: text;
  }
</style>
