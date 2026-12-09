import createDOMPurify from "dompurify";
import { marked, type Token, type Tokens } from "marked";

// Links and image requests must not resolve relative to the webview's origin.
const purifier = createDOMPurify(window);
purifier.addHook("uponSanitizeAttribute", (_, attr) => {
  if ((attr.attrName === "href" || attr.attrName === "src") && !/^https?:\/\//i.test(attr.attrValue)) {
    attr.keepAttr = false;
  }
});

purifier.addHook("afterSanitizeAttributes", (node) => {
  if (node.localName === "input") {
    // Task lists need their checked state, not an interactive form control.
    if (node.getAttribute("type")?.toLowerCase() === "checkbox") node.setAttribute("disabled", "");
    else node.remove();
  } else if (node.localName === "img") {
    node.setAttribute("referrerpolicy", "no-referrer");
  }
});

export function renderSafeMarkdown(markdown: string | Token[]): string {
  const html = typeof markdown === "string" ? marked.parse(markdown, { async: false }) : marked.parser(markdown);
  return purifier.sanitize(html, {
    ALLOWED_TAGS: [
      "h1", "h2", "h3", "h4", "h5", "h6", "p", "br", "hr", "blockquote",
      "ul", "ol", "li", "strong", "em", "del", "pre", "code", "a", "input", "img",
      "table", "thead", "tbody", "tr", "th", "td",
    ],
    ALLOWED_ATTR: ["title"],
    ADD_ATTR: (attr, tag) =>
      (tag === "a" && attr === "href") ||
      (tag === "ol" && attr === "start") ||
      (tag === "img" && (attr === "src" || attr === "alt")) ||
      (tag === "input" && (attr === "type" || attr === "checked")),
    ALLOW_ARIA_ATTR: false,
    ALLOW_DATA_ATTR: false,
  });
}

export type AssistantMarkdownPart =
  | { kind: "html"; html: string }
  | { kind: "openui"; program: string };

function isReportFence(token: Token, streaming: boolean): token is Tokens.Code {
  if (token.type !== "code") return false;
  const lang = token.lang?.trim().toLowerCase() ?? "";
  if (lang !== "openui" && lang !== "openui-lang" &&
      !(["", "text", "plaintext"].includes(lang) && /^\s*root\s*=\s*Report\s*\(/.test(token.text))) {
    return false;
  }
  // Marked also produces code tokens for indentation and for unclosed fences.
  const opener = /^ {0,3}(`{3,}|~{3,})/.exec(token.raw)?.[1];
  const closer = /\n {0,3}(`+|~+)$/.exec(token.raw.trimEnd())?.[1];
  return Boolean(opener && (streaming || (closer?.startsWith(opener) && token.text.trim())));
}

export function renderAssistantMarkdown(markdown: string, allowReports: boolean, streaming = false): AssistantMarkdownPart[] {
  const parts: AssistantMarkdownPart[] = [];
  let prose: Token[] = [];
  function flushProse() {
    if (!prose.length) return;
    const html = renderSafeMarkdown(prose);
    if (html.trim()) parts.push({ kind: "html", html });
    prose = [];
  }
  // Lex once so Markdown references on either side of a report still resolve.
  // Only inspect top-level blocks, not nested examples inside lists or quotes.
  for (const token of marked.lexer(markdown)) {
    if (allowReports && isReportFence(token, streaming)) {
      flushProse();
      parts.push({ kind: "openui", program: token.text });
    } else {
      prose.push(token);
    }
  }
  flushProse();
  return parts;
}
