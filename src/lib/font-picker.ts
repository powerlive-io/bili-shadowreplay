import type { SubtitleFontFamily } from "./subtitle-fonts";

/** Keyboard navigation shared by the font combobox inputs. */
export function handleFontPickerKeydown(
  event: KeyboardEvent,
  picker: {
    active: number;
    open: boolean;
    filtered: SubtitleFontFamily[];
    /** Open the list, resetting the query and highlighting the current value. */
    show: () => void;
    close: () => void;
    /** Highlight the option at this index and keep it in view. */
    move: (index: number) => void;
    choose: (font: SubtitleFontFamily) => void;
  },
) {
  const { key } = event;
  if (key === "ArrowDown" || key === "ArrowUp") {
    event.preventDefault();
    if (!picker.open) return picker.show();
    const step = key === "ArrowDown" ? 1 : -1;
    picker.move(Math.min(Math.max(picker.active + step, 0), Math.max(picker.filtered.length - 1, 0)));
  } else if (key === "Enter" && picker.open && picker.filtered[picker.active]) {
    event.preventDefault();
    picker.choose(picker.filtered[picker.active]);
  } else if (key === "Escape" && picker.open) {
    // Close only the list, not the surrounding dialog or editor.
    event.preventDefault();
    event.stopPropagation();
    picker.close();
  } else if (key === "Tab") {
    picker.close();
  }
}
