<script module lang="ts">
  export const SIDEBAR_WIDTH = 192;
  /** Collapsed: an icon rail, centered on the icons' fixed position. */
  export const SIDEBAR_RAIL_WIDTH = 52;
</script>

<script lang="ts">
  import { ChevronRight, Command } from "lucide-svelte";
  import { PALETTE_SHORTCUT } from "../command-palette";
  import { pages } from "../pages";
  import { settingsSections, type SettingsSectionId } from "../settings-sections";
  import { openCommandPalette } from "../stores/commands";
  import { hasNewVersion } from "../stores/version";
  import {
    MAC_TRAFFIC_LIGHTS,
    TRAFFIC_LIGHTS_INSET,
    windowDrag,
    windowState,
  } from "../window-chrome";
  import SidebarItem from "./SidebarItem.svelte";
  import SidebarToggle from "./SidebarToggle.svelte";
  interface Props {
    activeUrl: string;
    collapsed: boolean;
    settingsExpanded: boolean;
    currentSection: SettingsSectionId;
    settingsSectionIds: SettingsSectionId[];
    onActiveChange: (label: string) => void;
    onToggleCollapsed: () => void;
    onToggleSettings: () => void;
    onSelectSettingSection: (id: SettingsSectionId) => void;
  }

  let {
    activeUrl,
    collapsed,
    settingsExpanded,
    currentSection,
    settingsSectionIds,
    onActiveChange,
    onToggleCollapsed,
    onToggleSettings,
    onSelectSettingSection,
  }: Props = $props();

  const settingsListId = $props.id();
  let nav: HTMLElement;
  let activeSection = $derived(activeUrl === "设置" && settingsExpanded && !collapsed ? currentSection : null);

  $effect(() => {
    // Keep a palette jump visible even when the navigation itself scrolls.
    const selector = activeSection ? `[data-section="${activeSection}"]` : `[aria-current="page"]`;
    nav.querySelector(selector)?.scrollIntoView?.({ block: "nearest" });
  });

  // On macOS the toggle sits right after the traffic lights. The rail is too
  // narrow for that, so while collapsed the window title bar shows it instead.
  let lightsInset = $derived(MAC_TRAFFIC_LIGHTS && !$windowState.fullscreen);
</script>

<div
  class="flex shrink-0 flex-col overflow-hidden bg-chrome transition-[width] duration-200"
  style:width="{collapsed ? SIDEBAR_RAIL_WIDTH : SIDEBAR_WIDTH}px"
>
  <!-- Title bar part of the sidebar; on macOS the traffic lights sit here. -->
  <div
    class="flex h-10 shrink-0 items-center gap-2 overflow-hidden pr-3"
    style:padding-left="{lightsInset ? TRAFFIC_LIGHTS_INSET : 12}px"
    use:windowDrag
  >
    {#if !(MAC_TRAFFIC_LIGHTS && collapsed)}
      <SidebarToggle {collapsed} onToggle={onToggleCollapsed} />
    {/if}
    {#if !MAC_TRAFFIC_LIGHTS && !collapsed}
      <img src="/icon.svg" alt="" class="h-5 w-5 shrink-0" />
      <span class="truncate text-[13px] font-semibold text-fg">
        ShadowReplay
      </span>
    {/if}
  </div>
  <!-- The divider starts below the title row, so the traffic lights never sit on it. -->
  <div class="flex min-h-0 flex-1 flex-col border-r border-line px-2 pb-3 pt-1">
    <nav bind:this={nav} class="sidebar-scrollbar min-h-0 flex-1 space-y-0.5 overflow-y-auto" aria-label="主导航">
      {#each pages as page (page.label)}
        <SidebarItem
          label={page.label}
          active={activeUrl === page.label}
          {collapsed}
          onclick={() => onActiveChange(page.label)}
          dot={page.label === "关于" && $hasNewVersion}
        >
          {#snippet icon()}
            <page.icon class="h-4 w-4 shrink-0" />
          {/snippet}
          {#snippet trailing()}
            {#if page.label === "设置" && !collapsed}
              <button
                type="button"
                aria-label="设置子项"
                aria-expanded={settingsExpanded}
                aria-controls={settingsListId}
                title={settingsExpanded ? "收起设置子项" : "展开设置子项"}
                onclick={onToggleSettings}
                class="mr-1 grid h-6 w-6 shrink-0 place-items-center rounded-[5px] text-fg-muted hover:bg-fg/10 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
              >
                <ChevronRight
                  class="h-3.5 w-3.5 transition-transform motion-reduce:transition-none {settingsExpanded ? 'rotate-90' : ''}"
                  aria-hidden="true"
                />
              </button>
            {/if}
          {/snippet}
        </SidebarItem>
        {#if page.label === "设置" && !collapsed}
          <ul
            id={settingsListId}
            hidden={!settingsExpanded}
            aria-label="设置子项"
            class="ml-[17px] space-y-0.5 border-l border-line-strong py-0.5 pl-2"
          >
            {#each settingsSectionIds as id (id)}
              <li>
                <button
                  type="button"
                  data-section={id}
                  aria-current={activeSection === id ? "location" : undefined}
                  onclick={() => onSelectSettingSection(id)}
                  class="flex h-7 w-full items-center rounded-[6px] px-3 text-left text-[12px] hover:bg-control-hover focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent {activeSection === id ? 'font-medium text-accent-fg' : 'text-fg-secondary hover:text-fg'}"
                >
                  {settingsSections[id].title}
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      {/each}
    </nav>

    <!-- Like a sidebar item, so the rail keeps just its icon. -->
    <button
      type="button"
      class="mt-1 flex h-8 w-full shrink-0 items-center gap-2.5 overflow-hidden whitespace-nowrap rounded-[8px] px-2.5 text-[13px] text-fg-muted transition-colors hover:bg-control-hover hover:text-fg"
      title="命令面板（{PALETTE_SHORTCUT}）"
      onclick={openCommandPalette}
    >
      <Command class="h-4 w-4 shrink-0" />
      <span>命令面板</span>
      <kbd class="ml-auto font-sans text-[10px] text-fg-faint">{PALETTE_SHORTCUT}</kbd>
    </button>
  </div>
</div>

<style>
  :global(img.text-\[\#0A84FF\]) {
    filter: invert(48%) sepia(85%) saturate(2229%) hue-rotate(198deg)
      brightness(100%) contrast(101%);
  }

  :global(img.text-gray-700) {
    filter: invert(23%) sepia(10%) saturate(532%) hue-rotate(182deg)
      brightness(94%) contrast(90%);
  }

  :global(.dark img.text-\[\#0A84FF\]) {
    filter: invert(48%) sepia(85%) saturate(2229%) hue-rotate(198deg)
      brightness(100%) contrast(101%);
  }
</style>
