import { PLAYBACK_RATES } from "./playback-rates";

const SURFACE = "rgba(0, 0, 0, 0.5)";
const ACTIVE_SURFACE = "rgba(0, 128, 255, 0.5)";
const BORDER = "1px solid gray";

function applyStyle(element: HTMLElement, style: Partial<CSSStyleDeclaration>) {
  Object.assign(element.style, style);
}

export interface PlayerSettingsMenuOptions {
  onRateChange: (rate: number) => void;
  onOffsetChange: (offset: number) => void;
  signal: AbortSignal;
}

/** Playback rate and danmaku offset menu added to `parent`, Shaka's bottom control bar. */
export function createPlayerSettingsMenu(
  parent: HTMLElement,
  { onRateChange, onOffsetChange, signal }: PlayerSettingsMenuOptions
) {
  const doc = parent.ownerDocument;
  const button = doc.createElement("button");
  applyStyle(button, {
    height: "30px",
    minWidth: "30px",
    backgroundColor: SURFACE,
    color: "white",
    border: BORDER,
    padding: "0 10px",
    boxSizing: "border-box",
    fontSize: "1em",
    right: "10px",
    position: "absolute",
  });
  button.innerText = "⚙️";

  const menu = doc.createElement("div");
  applyStyle(menu, {
    position: "absolute",
    bottom: "40px",
    right: "10px",
    backgroundColor: "rgba(0, 0, 0, 0.8)",
    border: BORDER,
    padding: "8px",
    display: "none",
    zIndex: "1000",
  });

  const offsetContainer = doc.createElement("div");
  applyStyle(offsetContainer, { marginBottom: "8px" });

  const offsetLabel = doc.createElement("label");
  offsetLabel.innerText = "弹幕偏移(秒):";
  applyStyle(offsetLabel, { color: "white", marginRight: "8px" });

  const offsetInput = doc.createElement("input");
  offsetInput.type = "number";
  offsetInput.value = "0";
  applyStyle(offsetInput, {
    width: "60px",
    backgroundColor: SURFACE,
    color: "white",
    border: BORDER,
    padding: "2px 4px",
    boxSizing: "border-box",
  });

  offsetContainer.appendChild(offsetLabel);
  offsetContainer.appendChild(offsetInput);
  menu.appendChild(offsetContainer);

  const divider = doc.createElement("hr");
  applyStyle(divider, { border: "none", borderTop: BORDER, margin: "8px 0" });
  menu.appendChild(divider);

  const rateButtons = PLAYBACK_RATES.map((rate) => {
    const rateButton = doc.createElement("button");
    rateButton.innerText = `${rate}x`;
    applyStyle(rateButton, {
      display: "block",
      width: "100%",
      padding: "4px 8px",
      margin: "2px 0",
      backgroundColor: SURFACE,
      color: "white",
      border: BORDER,
      cursor: "pointer",
      textAlign: "left",
    });
    rateButton.addEventListener("click", () => {
      onRateChange(rate);
      highlightRate(rate);
    });
    rateButton.setAttribute("data-rate", rate.toString());
    menu.appendChild(rateButton);
    return { rate, button: rateButton };
  });

  function highlightRate(active: number) {
    for (const { rate, button: rateButton } of rateButtons) {
      rateButton.style.backgroundColor = rate === active ? ACTIVE_SURFACE : SURFACE;
    }
  }
  highlightRate(1);

  offsetInput.addEventListener("change", () => {
    onOffsetChange(parseFloat(offsetInput.value));
  });

  button.addEventListener("click", () => {
    const open = menu.style.display === "none";
    menu.style.display = open ? "block" : "none";
    button.style.backgroundColor = open ? ACTIVE_SURFACE : SURFACE;
  });

  // Close menu when clicking outside
  doc.addEventListener(
    "click",
    (e) => {
      if (!button.contains(e.target as Node) && !menu.contains(e.target as Node)) {
        menu.style.display = "none";
      }
    },
    { signal }
  );

  parent.appendChild(button);
  parent.appendChild(menu);
}
