import { tick } from "svelte";
import { handleFontPickerKeydown } from "./font-picker";
import type { SubtitleFontFamily } from "./subtitle-fonts";

/** Shared combobox interaction; each picker decides when to open and what to select. */
export class FontPicker {
  open = $state(false);
  query = $state("");
  active = $state(0);
  list = $state<HTMLUListElement>();

  constructor(
    private readonly show: () => void,
    private readonly choose: (font: SubtitleFontFamily) => void,
  ) {}

  openAt(index: number) {
    this.query = "";
    this.open = true;
    this.move(Math.max(0, index));
  }

  close = () => {
    this.open = false;
    this.query = "";
  };

  oninput = (event: Event & { currentTarget: HTMLInputElement }) => {
    this.query = event.currentTarget.value;
    this.active = 0;
    if (!this.open) this.show();
  };

  private move = async (index: number) => {
    this.active = index;
    await tick();
    this.list?.querySelector(`[data-index="${this.active}"]`)?.scrollIntoView({ block: "nearest" });
  };

  keydown(event: KeyboardEvent, filtered: SubtitleFontFamily[]) {
    handleFontPickerKeydown(event, {
      open: this.open,
      active: this.active,
      filtered,
      show: this.show,
      choose: this.choose,
      close: this.close,
      move: this.move,
    });
  }
}
