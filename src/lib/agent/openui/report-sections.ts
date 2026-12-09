import type { ElementNode } from "@openuidev/svelte-lang";

const categories = {
  ArchiveList: { label: "录播", field: "archives" },
  MaterialList: { label: "素材", field: "materialIds" },
  ProjectList: { label: "切片", field: "projectIds" },
  RoomList: { label: "直播间", field: "rooms" },
} as const;

export const shelfContext = Symbol("catalog shelf");
export const reportIndexHeading = Symbol("index named by its report");
export type CatalogCategory = keyof typeof categories;
export interface ShelfTab {
  kind: CatalogCategory;
  label: string;
  count: number;
  node: ElementNode;
}
type Section = { kind: "content"; node: unknown } | { kind: "catalog"; tabs: ShelfTab[] };

/** A single index can share its heading and count with the report. Preserve
 * distinct titles and all headings in mixed reports. */
export function sharedIndexHeading(sections: Section[], title: string) {
  if (sections.length !== 1) return;
  const only = sections[0];
  if (only.kind === "catalog" && only.tabs.length === 1) {
    const tab = only.tabs[0];
    const label = `${tab.label}列表`;
    if (title?.trim() === label) return { label, count: `${tab.count} 项` };
  } else if (only.kind === "content" && title?.trim() === "录播时间线") {
    const node = only.node as Partial<ElementNode> | null;
    if (node?.typeName === "Timeline" && Array.isArray(node.props?.moments))
      return { label: "录播时间线", count: `${node.props.moments.length} 个时间点` };
  }
}

function tabFor(value: unknown): ShelfTab | undefined {
  const node = value as Partial<ElementNode> | null;
  if (node?.type !== "element" || typeof node.typeName !== "string" ||
      !Object.prototype.hasOwnProperty.call(categories, node.typeName)) return;
  const kind = node.typeName as CatalogCategory;
  const { label, field } = categories[kind];
  const items = node.props?.[field];
  return { kind, label, count: Array.isArray(items) ? items.length : 0, node: node as ElementNode };
}

/** Group only consecutive, distinct catalog kinds. Never move content across
 * a timeline/table or merge two lists the model deliberately kept separate. */
export function reportSections(nodes: unknown[] | undefined): Section[] {
  const result: Section[] = [];
  if (!Array.isArray(nodes)) return result;
  for (const node of nodes) {
    const tab = tabFor(node);
    const prev = result[result.length - 1];
    if (!tab) result.push({ kind: "content", node });
    else if (prev?.kind === "catalog" && !prev.tabs.some(t => t.kind === tab.kind)) prev.tabs.push(tab);
    else result.push({ kind: "catalog", tabs: [tab] });
  }
  return result;
}
