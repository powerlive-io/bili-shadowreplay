<script lang="ts">
  import { invoke, TAURI_ENV } from "../lib/invoker";
  import { open } from "@tauri-apps/plugin-dialog";
  import { disable, enable, isEnabled } from "@tauri-apps/plugin-autostart";
  import { clickOutside } from "../lib/actions/clickOutside";

  import { DANMU_DISPLAY_AREAS, type Config, type McpServerStatus } from "../lib/interface";
  import { AudioLines, Cloud, Cpu, RefreshCw, Copy, FolderOpen, Sun, Moon, Monitor } from "lucide-svelte";
  import { onMount } from "svelte";
  import ApiEndpointForm from "../lib/components/ApiEndpointForm.svelte";
  import LlmSettings from "../lib/components/LlmSettings.svelte";
  import ProviderPicker from "../lib/components/ProviderPicker.svelte";
  import TranscribeCredentials from "../lib/components/TranscribeCredentials.svelte";
  import PowerLiveAccount from "../lib/components/PowerLiveAccount.svelte";
  import PowerLiveHotwords from "../lib/components/PowerLiveHotwords.svelte";
  import PowerLiveSentenceLength from "../lib/components/PowerLiveSentenceLength.svelte";
  import PageTitlebar from "../lib/components/PageTitlebar.svelte";
  import RenderSettingsFields from "../lib/components/RenderSettingsFields.svelte";
  import RecordingStorageSettings from "../lib/components/RecordingStorageSettings.svelte";
  import {
    settingsSections,
    visibleSettingsSections,
    type SettingsSectionId,
    type SettingsTarget,
  } from "../lib/settings-sections";
  import { normalizeRenderSettings } from "../lib/project-timeline";
  import { registerCommands } from "../lib/stores/commands";
  import {
    themePreference,
    setThemePreference,
    type ThemePreference,
  } from "../lib/stores/theme";

  let { active = true, currentSection = $bindable("powerlive") }: {
    active?: boolean;
    currentSection?: SettingsSectionId;
  } = $props();
  let showStorageSettings = $state(false);

  const themeOptions: { value: ThemePreference; label: string }[] = [
    { value: "system", label: "跟随系统" },
    { value: "light", label: "亮色" },
    { value: "dark", label: "暗色" },
  ];

  const themeIcons = { system: Monitor, light: Sun, dark: Moon };

  let scroller: HTMLElement | null = $state(null);
  const sectionInset = 20;
  let revealedTop: number | null = null;
  let scrollTimer: ReturnType<typeof setTimeout>;

  function headings() {
    return Array.from(scroller.querySelectorAll<HTMLElement>("[data-settings-section]"));
  }

  function updateLocation() {
    if (!active || !scroller?.clientHeight) return;
    const { scrollTop, scrollHeight, clientHeight } = scroller;
    // An option may be centred, or several final headings may share the
    // same clamped scroll position. Keep the explicit selection until we move.
    if (revealedTop !== null && Math.abs(scrollTop - revealedTop) <= 1) return;
    revealedTop = null;
    const top = scroller.getBoundingClientRect().top + sectionInset + 1;
    const atEnd = scrollTop > 0 && scrollTop + clientHeight >= scrollHeight - 1;
    const heading = headings().reverse().find(h => atEnd || h.getBoundingClientRect().top <= top);
    currentSection = (heading?.dataset.settingsSection as SettingsSectionId) ?? "powerlive";
  }

  function scheduleLocation() {
    // Don't scroll the sidebar through every intermediate item during a smooth jump.
    clearTimeout(scrollTimer);
    scrollTimer = setTimeout(updateLocation, 90);
  }

  $effect(() => {
    if (!active || !scroller || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(scheduleLocation);
    observer.observe(scroller);
    observer.observe(scroller.firstElementChild);
    return () => {
      observer.disconnect();
      clearTimeout(scrollTimer);
    };
  });

  export function getSectionIds() {
    return visibleSettingsSections(TAURI_ENV, !configError && setting_model !== null);
  }

  /** Scrolls to a section heading or an individual setting and highlights it. */
  export function reveal(destination: SettingsTarget) {
    const isSection = typeof destination !== "string";
    const attribute = isSection ? "data-settings-section" : "data-setting";
    const id = isSection ? destination.section : destination;
    const target = scroller?.querySelector<HTMLElement>(`[${attribute}="${CSS.escape(id)}"]`);
    if (!scroller || !target) return;
    const top =
      target.getBoundingClientRect().top -
      scroller.getBoundingClientRect().top +
      scroller.scrollTop;
    // Align section headings with the page padding. Centre individual options.
    const offset = isSection ? sectionInset : Math.max(72, (scroller.clientHeight - target.offsetHeight) / 2);
    const heading = headings().reverse().find(h =>
      h === target || (h.compareDocumentPosition(target) & Node.DOCUMENT_POSITION_FOLLOWING),
    );
    if (heading) currentSection = heading.dataset.settingsSection as SettingsSectionId;
    revealedTop = Math.max(0, Math.min(top - offset, scroller.scrollHeight - scroller.clientHeight));
    const reduceMotion = matchMedia("(prefers-reduced-motion: reduce)").matches;
    scroller.scrollTo({ top: top - offset, behavior: reduceMotion ? "auto" : "smooth" });
    if (reduceMotion) return;
    // Held until the page has slid in, then fades back to the option's own background.
    const accentSoft = getComputedStyle(target).getPropertyValue("--c-accent-soft");
    const highlight = { backgroundColor: `rgb(${accentSoft})` };
    target.animate([highlight, { ...highlight, offset: 0.4 }], {
      duration: 2000,
      easing: "ease-out",
    });
  }

  onMount(() =>
    registerCommands([
      ...Object.values(settingsSections).flatMap((section) =>
        section.options.map((option) => ({
          id: `setting:${option.id}`,
          group: "setting" as const,
          title: option.title,
          detail: section.title,
          keywords: option.keywords,
          icon: section.icon,
          page: "设置",
          // Options the current configuration hides have no anchor.
          available: () => Boolean(scroller?.querySelector(`[data-setting="${option.id}"]`)),
          run: () => reveal(option.id),
        })),
      ),
      {
        id: "open-log-folder",
        group: "action",
        title: "打开日志文件夹",
        detail: "设置",
        icon: FolderOpen,
        keywords: ["log", "logs", "folder"],
        available: () => TAURI_ENV,
        run: handleLogFolder,
      },
      ...themeOptions.map((option) => ({
        id: `theme:${option.value}`,
        group: "action" as const,
        title: `外观主题：${option.label}`,
        detail: "设置",
        icon: themeIcons[option.value],
        keywords: ["theme", "appearance", option.value],
        available: () => $themePreference !== option.value,
        run: () => setThemePreference(option.value),
      })),
    ]),
  );

  let setting_model = $state<Config | null>(null);
  let configError = $state("");
  let displayAreaIndex = $derived(DANMU_DISPLAY_AREAS.indexOf(setting_model?.danmu_ass_options.display_area ?? 100));
  let danmuStyleError = $state("");
  let danmuSaveChain = Promise.resolve();
  let intervalDraft = $derived(setting_model?.status_check_interval);
  let intervalSaving = $state(false);
  let intervalError = $state("");
  let ipv4Saving = $state(false);
  let ipv4Error = $state("");
  let show_clip_name_help = $state(false);
  let whisperModelDraft = $derived(setting_model?.whisper_model ?? "");
  let whisperModelSaving = $state(false);
  let whisperModelError = $state("");
  let pendingGenerator = $state<string | null>(null);
  let powerLiveLoggedIn = $state(false);
  let generatorError = $state("");

  async function chooseSubtitleProvider(provider: string) {
    if (!setting_model || pendingGenerator || provider === setting_model.subtitle_generator_type) return;
    if (provider === "powerlive" && !powerLiveLoggedIn) return;
    pendingGenerator = provider;
    generatorError = "";
    try {
      await invoke("update_subtitle_generator_type", { subtitleGeneratorType: provider });
      setting_model.subtitle_generator_type = provider;
    } catch (error) {
      generatorError = `字幕服务未切换：${error}`;
    } finally {
      pendingGenerator = null;
    }
  }
  let autoGenerateSaving = $state(false);
  let autoGenerateError = $state("");
  let launchAtLogin = $state(false);
  let mcpStatus: McpServerStatus | null = $state(null);
  let mcpLoading = $state(true);
  let mcpError = $state("");
  let mcpPortDraft: number | undefined = $state(18763);
  let mcpPortError = $state("");
  let mcpSaveMessage = $state("");
  let mcpCopyMessage = $state("");
  let mcpPortChanged = $derived(
    mcpStatus !== null && mcpPortDraft !== mcpStatus.port,
  );
  let mcpUrl = $derived(mcpStatus?.url || `http://127.0.0.1:${setting_model?.mcp_port}/mcp`);
  let mcpClientConfig = $derived(
    JSON.stringify(
      { mcpServers: { bsr: { type: "http", url: mcpUrl } } },
      null,
      2,
    ),
  );

  function applyMcpServerStatus(
    status: McpServerStatus,
    resetPortDraft = true,
  ) {
    mcpStatus = status;
    setting_model.mcp_enabled = status.enabled;
    setting_model.mcp_port = status.port;
    if (resetPortDraft) mcpPortDraft = status.port;
    mcpError = status.error || "";
  }

  async function loadMcpServerStatus() {
    mcpLoading = true;
    mcpError = "";
    mcpPortError = "";
    mcpSaveMessage = "";
    try {
      applyMcpServerStatus(
        await invoke<McpServerStatus>("get_mcp_server_status"),
      );
    } catch (error) {
      mcpError = String(error);
    } finally {
      mcpLoading = false;
    }
  }

  async function updateMcpServer() {
    if (!mcpStatus) return;
    // 开关沿用已经保存的端口，输入框中的未保存内容不会改变监听地址。
    await saveMcpServer(setting_model.mcp_enabled);
  }

  async function updateMcpPort() {
    if (!mcpStatus) return;
    mcpSaveMessage = "";
    if (
      mcpPortDraft === undefined ||
      !Number.isInteger(mcpPortDraft) ||
      mcpPortDraft < 1024 ||
      mcpPortDraft > 65535
    ) {
      mcpPortError = "端口必须为 1024–65535 之间的整数";
      return;
    }
    mcpPortError = "";
    await saveMcpServer(mcpStatus.enabled, mcpPortDraft);
  }

  async function saveMcpServer(enabled: boolean, port?: number) {
    if (!mcpStatus || mcpLoading) return;
    const previousStatus = mcpStatus;
    const resetPortDraft = port !== undefined;
    mcpLoading = true;
    mcpError = "";
    mcpSaveMessage = "";
    mcpCopyMessage = "";
    try {
      const status = await invoke<McpServerStatus>("update_mcp_server", {
        enabled,
        ...(port === undefined ? {} : { port }),
      });
      applyMcpServerStatus(status, resetPortDraft);
      if (resetPortDraft) {
        mcpSaveMessage = status.port !== previousStatus.port
          ? `端口已保存${status.running ? "，服务已切换到新端口" : ""}。请将外部 Agent 的 MCP 地址更新为 ${status.url}`
          : "端口已保存";
      }
    } catch (error) {
      applyMcpServerStatus(previousStatus, resetPortDraft);
      // 更新失败后读取实际状态，避免将保存失败或服务启动失败显示为成功。
      try {
        applyMcpServerStatus(
          await invoke<McpServerStatus>("get_mcp_server_status"),
          resetPortDraft,
        );
      } catch {
        // 无法重新读取时保留最后一次确认过的状态。
      }
      mcpError = String(error);
    } finally {
      mcpLoading = false;
    }
  }

  async function copyMcpConnection(content: string, label: string) {
    mcpCopyMessage = "";
    try {
      await navigator.clipboard.writeText(content);
      mcpCopyMessage = `${label}已复制`;
    } catch {
      mcpCopyMessage = "复制失败，请手动选择并复制下方内容";
    }
  }

  async function loadSettings() {
    configError = "";
    try {
      const config = await invoke<Config>("get_config");
      config.auto_generate.render_settings = normalizeRenderSettings(config.auto_generate.render_settings);
      setting_model = config;
    } catch (error) {
      configError = `读取设置失败：${error}`;
      return;
    }
    await loadMcpServerStatus();
  }

  async function updateAutoGenerate() {
    if (!setting_model || autoGenerateSaving) return;
    autoGenerateSaving = true;
    autoGenerateError = "";
    const settings = setting_model.auto_generate;
    try {
      await invoke("update_auto_generate", {
        enabled: settings.enabled,
        encodeDanmu: settings.encode_danmu,
        renderSettings: { ...settings.render_settings },
      });
    } catch (error) {
      autoGenerateError = "自动生成设置保存失败：" + String(error);
    } finally {
      autoGenerateSaving = false;
    }
  }

  async function browse_folder() {
    const selected = await open({ directory: true });
    return Array.isArray(selected) ? selected[0] : selected;
  }

  async function update_notify() {
    await invoke("update_notify", {
      liveStartNotify: setting_model.live_start_notify,
      liveEndNotify: setting_model.live_end_notify,
      clipNotify: setting_model.clip_notify,
      postNotify: setting_model.post_notify,
    });
  }

  async function handleOutputChange() {
    const new_folder = await browse_folder();
    if (new_folder) {
      try {
        await invoke("set_output_path", {
          outputPath: new_folder,
        });
        setting_model.output = new_folder;
      } catch (e) {
        alert(e);
      }
    }
  }

  async function handleLogFolder() {
    await invoke("open_log_folder");
  }

  async function update_subtitle_setting() {
    await invoke("update_subtitle_setting", {
      autoSubtitle: setting_model.auto_subtitle,
    });
  }

  async function update_status_check_interval() {
    const config = setting_model;
    if (!config || intervalSaving) return;
    intervalError = "";
    if (intervalDraft == null || !Number.isSafeInteger(intervalDraft)) {
      intervalDraft = config.status_check_interval;
      intervalError = "检查间隔未保存：请输入整数秒数。";
      return;
    }
    const interval = Math.max(10, intervalDraft);
    intervalDraft = interval;
    if (interval === config.status_check_interval) return;
    intervalSaving = true;
    try {
      await invoke("update_status_check_interval", { interval });
      config.status_check_interval = interval;
    } catch (error) {
      intervalDraft = config.status_check_interval;
      intervalError = `检查间隔未保存：${error}`;
    } finally {
      intervalSaving = false;
    }
  }

  async function updateStreamIpv4Only() {
    const config = setting_model;
    if (!config || ipv4Saving) return;
    const enabled = config.stream_ipv4_only;
    ipv4Saving = true;
    ipv4Error = "";
    try {
      await invoke("update_stream_ipv4_only", { enabled });
    } catch (error) {
      config.stream_ipv4_only = !enabled;
      ipv4Error = `网络设置未保存：${error}`;
    } finally {
      ipv4Saving = false;
    }
  }

  async function update_webhook_url() {
    await invoke("update_webhook_url", {
      webhookUrl: setting_model.webhook_url,
    });
  }

  async function browseWhisperModel() {
    const selected = await open({
      multiple: false,
      filters: [{ name: "Whisper Model", extensions: ["bin"] }],
    });
    if (selected) await saveWhisperModel(selected);
  }

  async function saveWhisperModel(path: string) {
    if (!path || whisperModelSaving || path === setting_model.whisper_model) return;
    whisperModelSaving = true;
    whisperModelError = "";
    try {
      await invoke("update_whisper_model", { whisperModel: path });
      setting_model.whisper_model = path;
    } catch (error) {
      whisperModelError = `模型路径未保存：${error}`;
    } finally {
      whisperModelSaving = false;
    }
  }

  function update_danmu_ass_options() {
    const options = setting_model.danmu_ass_options;
    options.display_area = DANMU_DISPLAY_AREAS[displayAreaIndex];
    const payload = { fontSize: options.font_size, opacity: options.opacity, displayArea: options.display_area };
    // Keyboard steps and blur saves can be committed faster than the server replies.
    danmuSaveChain = danmuSaveChain.then(async () => {
      try {
        await invoke("update_danmu_ass_options", payload);
        danmuStyleError = "";
      } catch (error) {
        danmuStyleError = `弹幕样式未保存：${error}`;
      }
    });
  }

  async function loadLaunchAtLogin() {
    if (!TAURI_ENV) return;
    try {
      launchAtLogin = await isEnabled();
    } catch (e) {
      console.error("Failed to read autostart status:", e);
    }
  }

  async function updateLaunchAtLogin() {
    const next = launchAtLogin;
    try {
      if (next) {
        await enable();
      } else {
        await disable();
      }
    } catch (e) {
      launchAtLogin = !next;
      alert(e);
    }
  }

  onMount(() => {
    void loadSettings();
    void loadLaunchAtLogin();
  });
</script>

{#snippet sectionHeading(id: SettingsSectionId)}
  {@const { title, icon: Icon } = settingsSections[id]}
  <h2 data-settings-section={id} class="flex items-center gap-2 rounded text-[14px] font-semibold text-fg">
    <Icon class="h-4 w-4 text-fg-muted" />
    <span>{title}</span>
  </h2>
{/snippet}

<PageTitlebar title="设置" />

<div bind:this={scroller} onscroll={scheduleLocation} class="settings-scroll flex-1 overflow-auto custom-scrollbar-light bg-canvas">
  <div>
    <div class="p-5 space-y-5">
      <!-- Settings Sections -->
      <div class="ui-card" data-setting="powerlive" data-settings-section="powerlive">
        <PowerLiveAccount active={active && (TAURI_ENV || !!setting_model)} onloginchange={(loggedIn) => powerLiveLoggedIn = loggedIn} />
      </div>
      <div class="space-y-5 pb-6">
        <div class="space-y-3">
          {@render sectionHeading("general")}
          <div class="ui-card divide-y divide-line">
            <div class="px-4 py-3" data-setting="theme">
              <div class="flex items-center justify-between gap-6">
                <div>
                  <h3 class="ui-label">外观主题</h3>
                  <p class="ui-hint mt-0.5">
                    选择主窗口的外观；预览与切片编辑窗口将始终使用暗色。
                  </p>
                </div>
                <div class="ui-tabs shrink-0" role="radiogroup" aria-label="外观主题">
                  {#each themeOptions as option (option.value)}
                    <button
                      type="button"
                      role="radio"
                      class="ui-tab"
                      class:active={$themePreference === option.value}
                      aria-checked={$themePreference === option.value}
                      onclick={() => setThemePreference(option.value)}
                    >
                      {option.label}
                    </button>
                  {/each}
                </div>
              </div>
            </div>
            {#if TAURI_ENV}
              <div class="px-4 py-3" data-setting="launch-at-login">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      开机自动启动
                    </h3>
                    <p class="ui-hint mt-0.5">
                      登录系统后自动打开应用
                    </p>
                  </div>
                  <label class="ui-switch">
                    <input
                      type="checkbox"
                      bind:checked={launchAtLogin}
                      onchange={updateLaunchAtLogin}
                    />
                    <span></span>
                  </label>
                </div>
              </div>
            {/if}
            {#if setting_model}
              <div class="px-4 py-3" data-setting="status-check-interval">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      直播间状态检查间隔
                    </h3>
                    <p class="ui-hint mt-0.5">
                      未开播或关闭自动录制时，两次检查之间的等待秒数。录制中断时会先快速重试。
                    </p>
                  </div>
                  <div class="flex items-center space-x-2">
                    <input
                      type="number"
                      class="ui-input w-24"
                      aria-label="直播间状态检查间隔（秒）"
                      min="10"
                      step="1"
                      disabled={intervalSaving}
                      bind:value={intervalDraft}
                      onblur={update_status_check_interval}
                    />
                  </div>
                </div>
                {#if intervalError}<p role="alert" class="mt-1 text-xs text-danger-fg">{intervalError}</p>{/if}
              </div>
              <div class="px-4 py-3" data-setting="webhook">
                <div class="setting-field">
                  <div>
                    <h3 class="ui-label">
                      Webhook URL
                    </h3>
                    <p class="ui-hint mt-0.5">
                      设置 Webhook URL，用于接收事件通知，见<a
                        href="https://bsr.powerlive.io/usage/features/webhook.html"
                        class="text-accent-fg hover:underline"
                        target="_blank">Webhook 文档</a
                      >
                    </p>
                  </div>
                  <div class="flex items-center space-x-2">
                    <input
                      type="text"
                      class="ui-input w-full"
                      bind:value={setting_model.webhook_url}
                      onchange={update_webhook_url}
                      placeholder="https://example.com/webhook"
                    />
                  </div>
                </div>
              </div>
            {/if}
          </div>
        </div>
        <!-- API Server Settings -->
        {#if !TAURI_ENV}
          <div class="space-y-3">
            {@render sectionHeading("api")}
            <div class="ui-card px-4 py-3" data-setting="api-endpoint">
              <ApiEndpointForm />
            </div>
          </div>
        {/if}

        {#if configError}
          <div class="ui-card flex flex-wrap items-center gap-3 px-4 py-3">
            <p class="text-[12px] text-danger-fg" role="alert">{configError}</p>
            <button class="ui-btn ui-btn-sm" onclick={loadSettings}>重新读取设置</button>
          </div>
        {:else if !setting_model}
          <p class="ui-hint" role="status">正在读取设置…</p>
        {:else}
          <div class="space-y-3">
            {@render sectionHeading("network")}
            <div class="ui-card px-4 py-3" data-setting="stream-ipv4-only">
              <div class="flex items-center justify-between gap-6">
                <div>
                  <label class="ui-label" for="stream-ipv4-only">直播流下载仅使用 IPv4</label>
                  <p class="ui-hint mt-0.5" id="stream-ipv4-hint">
                    直播分片下载缓慢或频繁超时时，可尝试开启。下次开始录制或重连时生效，不影响系统网络设置。
                  </p>
                </div>
                <label class="ui-switch shrink-0">
                  <input
                    id="stream-ipv4-only"
                    type="checkbox"
                    aria-describedby="stream-ipv4-hint"
                    bind:checked={setting_model.stream_ipv4_only}
                    onchange={updateStreamIpv4Only}
                    disabled={ipv4Saving}
                  />
                  <span></span>
                </label>
              </div>
              {#if ipv4Error}<p role="alert" class="mt-1 text-xs text-danger-fg">{ipv4Error}</p>{/if}
            </div>
          </div>

          <!-- MCP Server Settings -->
          <div class="space-y-3">
            {@render sectionHeading("mcp")}
            <div class="ui-card divide-y divide-line">
              <div class="px-4 py-3 space-y-3" data-setting="mcp-enabled">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      启用 MCP Server
                    </h3>
                    <p class="ui-hint mt-0.5">
                      允许本机外部 Agent 查询录播、管理录制及生成素材等操作，修改立即生效并自动保存
                    </p>
                  </div>
                  <label class="ui-switch">
                    <input
                      type="checkbox"
                      aria-label="启用 MCP Server"
                      bind:checked={setting_model.mcp_enabled}
                      onchange={updateMcpServer}
                      disabled={mcpLoading || !mcpStatus}
                    />
                    <span></span>
                  </label>
                </div>
                <div class="flex items-center gap-2" aria-live="polite">
                  <span
                    class={mcpStatus?.running
                      ? "ui-badge ui-badge-success"
                      : "ui-badge"}
                  >
                    {mcpLoading
                      ? "正在更新状态…"
                      : !mcpStatus
                        ? "无法获取服务状态"
                        : mcpStatus.running
                          ? "运行中"
                          : mcpStatus.enabled
                            ? "已启用，服务未运行"
                            : "已关闭"}
                  </span>
                  <button
                    type="button"
                    class="ui-btn ui-btn-sm ui-btn-ghost"
                    onclick={loadMcpServerStatus}
                    disabled={mcpLoading}
                  >
                    <RefreshCw class="w-3.5 h-3.5" />
                    刷新状态
                  </button>
                </div>
                {#if mcpError}
                  <p class="text-[12px] text-danger-fg whitespace-pre-wrap" role="alert">
                    {mcpError}
                  </p>
                {/if}
              </div>
              <div class="px-4 py-3 space-y-3" data-setting="mcp-port">
                <div class="flex flex-wrap items-center justify-between gap-4">
                  <div>
                    <label
                      for="mcp-server-port"
                      class="ui-label"
                    >
                      MCP 端口
                    </label>
                    <p class="ui-hint mt-0.5">
                      默认 18763，可使用 1024–65535；保存后立即生效，服务关闭时也会保存
                    </p>
                  </div>
                  <div class="flex items-center gap-2">
                    <input
                      id="mcp-server-port"
                      type="number"
                      min="1024"
                      max="65535"
                      step="1"
                      class="ui-input w-28"
                      bind:value={mcpPortDraft}
                      disabled={mcpLoading || !mcpStatus}
                      aria-invalid={mcpPortError ? "true" : "false"}
                      aria-describedby={mcpPortError ? "mcp-port-error" : undefined}
                      oninput={() => {
                        mcpPortError = "";
                        mcpSaveMessage = "";
                      }}
                    />
                    <button
                      type="button"
                      class="ui-btn ui-btn-primary"
                      onclick={updateMcpPort}
                      disabled={mcpLoading || !mcpStatus}
                    >
                      保存端口
                    </button>
                  </div>
                </div>
                {#if mcpPortChanged}
                  <p class="text-[12px] text-fg-muted">
                    端口更改尚未保存，开关仍使用已保存的端口 {mcpStatus?.port}。
                  </p>
                {/if}
                {#if mcpPortError}
                  <p id="mcp-port-error" class="text-[12px] text-danger-fg" role="alert">
                    {mcpPortError}
                  </p>
                {/if}
                {#if mcpSaveMessage}
                  <p class="text-[12px] text-success-fg break-all" role="status">
                    {mcpSaveMessage}
                  </p>
                {/if}
              </div>
              <div class="px-4 py-3 space-y-3" data-setting="mcp-url">
                <div class="flex items-center justify-between gap-3">
                  <h3 class="ui-label">
                    连接地址（Streamable HTTP）
                  </h3>
                  <button
                    type="button"
                    class="ui-btn ui-btn-sm"
                    onclick={() => copyMcpConnection(mcpUrl, "地址")}
                  >
                    <Copy class="w-3.5 h-3.5" />
                    复制地址
                  </button>
                </div>
                <code
                  class="block select-text break-all rounded-[8px] border border-line bg-sunken px-3 py-2 text-[12px] text-fg"
                >{mcpUrl}</code>
                <p class="ui-hint">
                  服务仅监听 BSR 所在机器的 127.0.0.1；使用 Docker 时，这是容器内的地址。外部客户端负责操作确认；BSR 只读模式下仅提供查询工具。见<a
                    href="https://bsr.powerlive.io/usage/features/mcp.html"
                    class="text-accent-fg hover:underline"
                    target="_blank"
                    rel="noreferrer">MCP 使用文档</a
                  >。
                </p>
                <details>
                  <summary class="cursor-pointer text-[12px] text-fg-secondary hover:text-fg">
                    客户端配置示例
                  </summary>
                  <div class="mt-3 space-y-2">
                    <pre
                      class="overflow-auto select-text rounded-[8px] border border-line bg-sunken p-3 text-[11px] text-fg"
                    ><code>{mcpClientConfig}</code></pre>
                    <div class="flex flex-wrap items-center justify-between gap-2">
                      <p class="ui-hint">
                        配置格式因客户端而异，请选择 HTTP 传输并使用上方 URL
                      </p>
                      <button
                        type="button"
                        class="ui-btn ui-btn-sm"
                        onclick={() => copyMcpConnection(mcpClientConfig, "配置")}
                      >
                        <Copy class="w-3.5 h-3.5" />
                        复制配置
                      </button>
                    </div>
                  </div>
                </details>
                {#if mcpCopyMessage}
                  <p class="text-[12px] text-fg-muted" aria-live="polite">
                    {mcpCopyMessage}
                  </p>
                {/if}
              </div>
            </div>
          </div>
          <!-- Storage Settings -->
          <div class="space-y-3">
            {@render sectionHeading("storage")}
            <div class="ui-card divide-y divide-line">
              <div class="px-4 py-3" data-setting="recording-storage">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">录制存储</h3>
                    <p class="ui-hint mt-0.5">管理存储位置和新录播的默认存储</p>
                  </div>
                  <button class="ui-btn shrink-0" onclick={() => showStorageSettings = true}>管理</button>
                </div>
              </div>
              <div class="px-4 py-3" data-setting="output-path">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">素材保存路径</h3>
                    <p class="ui-hint mt-0.5">
                      生成的素材和切片工程文件存放在这里。{#if !TAURI_ENV}使用 Docker 时，可通过卷挂载更换宿主机上的保存位置。{/if}
                    </p>
                    <p class="ui-hint mt-0.5 break-all">{setting_model.output}</p>
                  </div>
                  {#if TAURI_ENV}
                    <button class="ui-btn" onclick={handleOutputChange}>
                      变更
                    </button>
                  {/if}
                </div>
              </div>
              <div class="px-4 py-3" data-setting="log-folder">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">日志文件夹</h3>
                    <p class="ui-hint mt-0.5">
                      {#if TAURI_ENV}
                        查看应用程序日志文件
                      {:else}
                        日志保存在服务端。使用 Docker 时，可运行 <code>docker logs 容器名</code> 查看。
                      {/if}
                    </p>
                  </div>
                  {#if TAURI_ENV}
                    <button class="ui-btn" onclick={handleLogFolder}>
                      打开
                    </button>
                  {/if}
                </div>
              </div>
            </div>
          </div>

          <!-- Notification Settings -->
          <div class="space-y-3">
            {@render sectionHeading("notifications")}
            {#if !TAURI_ENV}
              <p class="ui-card ui-hint px-4 py-3">
                系统通知仅在桌面版发送。要接收服务端事件，请在基础设置中配置
                <button class="text-accent-fg hover:underline" onclick={() => reveal("webhook")}>Webhook URL</button>。
              </p>
            {:else}
            <div class="ui-card divide-y divide-line">
              <!-- Stream Start -->
              <div class="px-4 py-3" data-setting="notify-live-start">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      直播开始通知
                    </h3>
                    <p class="ui-hint mt-0.5">
                      当直播间开始直播时，会收到通知
                    </p>
                  </div>
                  <label class="ui-switch">
                    <input
                      type="checkbox"
                      bind:checked={setting_model.live_start_notify}
                      onchange={update_notify}
                    />
                    <span></span>
                  </label>
                </div>
              </div>
              <div class="px-4 py-3" data-setting="notify-live-end">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      下播通知
                    </h3>
                    <p class="ui-hint mt-0.5">
                      当直播间结束直播时，会收到通知
                    </p>
                  </div>
                  <label class="ui-switch">
                    <input
                      type="checkbox"
                      bind:checked={setting_model.live_end_notify}
                      onchange={update_notify}
                    />
                    <span></span>
                  </label>
                </div>
              </div>
              <div class="px-4 py-3" data-setting="notify-clip">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      素材生成通知
                    </h3>
                    <p class="ui-hint mt-0.5">
                      生成新素材后，会收到通知
                    </p>
                  </div>
                  <label class="ui-switch">
                    <input
                      type="checkbox"
                      bind:checked={setting_model.clip_notify}
                      onchange={update_notify}
                    />
                    <span></span>
                  </label>
                </div>
              </div>
              <div class="px-4 py-3" data-setting="notify-post">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      投稿完成通知
                    </h3>
                    <p class="ui-hint mt-0.5">
                      当投稿完成时，会收到通知
                    </p>
                  </div>
                  <label class="ui-switch">
                    <input
                      type="checkbox"
                      bind:checked={setting_model.post_notify}
                      onchange={update_notify}
                    />
                    <span></span>
                  </label>
                </div>
              </div>
            </div>
            {/if}
          </div>

          <!-- Shared LLM Settings -->
          <div class="space-y-3">
            {@render sectionHeading("llm")}
            {#key setting_model.llm}
              <LlmSettings initialConfig={setting_model.llm} />
            {/key}
          </div>

          <!-- Subtitle Generation Settings -->
          <div class="space-y-3">
            {@render sectionHeading("subtitles")}
            <div class="ui-card divide-y divide-line">
              <!-- Auto Subtitle Generation -->
              <div class="px-4 py-3" data-setting="auto-subtitle">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      自动生成字幕
                    </h3>
                    <p class="ui-hint mt-0.5">
                      启用后，素材生成后会自动识别字幕
                    </p>
                  </div>
                  <label class="ui-switch">
                    <input
                      type="checkbox"
                      bind:checked={setting_model.auto_subtitle}
                      onchange={update_subtitle_setting}
                    />
                    <span></span>
                  </label>
                </div>
              </div>
              <ProviderPicker
                setting="subtitle-generator"
                title="字幕服务提供商"
                hint="切换后立即生效。本地 Whisper 不上传音频；选择云服务后，生成字幕时会上传音频，并可能产生费用。"
                presets={[
                  { value: "moss", name: "MOSS Pro", icon: AudioLines, detail: "多人转写" },
                  { value: "tencent", name: "腾讯云", icon: Cloud, detail: "录音文件识别极速版" },
                  { value: "powerlive", name: "PowerLive", logo: "powerlive.svg", disabled: !powerLiveLoggedIn,
                    detail: powerLiveLoggedIn ? "使用账号额度" : "需先登录" },
                ]}
                other={[
                  { value: "whisper", name: "本地 Whisper", icon: Cpu, detail: "离线识别" },
                  { value: "whisper_online", name: "在线 Whisper", detail: "兼容 API" },
                ]}
                selected={pendingGenerator ?? setting_model.subtitle_generator_type}
                disabled={pendingGenerator !== null}
                onchoose={chooseSubtitleProvider}
              />
              {#if generatorError}<p class="px-4 py-2 text-sm text-danger-fg" role="alert">{generatorError}</p>{/if}
              {#if setting_model.subtitle_generator_type === "moss" || setting_model.subtitle_generator_type === "tencent"}
                {@const provider = setting_model.subtitle_generator_type}
                {#key provider}
                  <TranscribeCredentials {provider} configured={!!setting_model.transcribe?.[provider]} onsaved={() => {
                    setting_model.transcribe ??= {};
                    setting_model.transcribe[provider] = {};
                  }} />
                {/key}
              {:else if setting_model.subtitle_generator_type === "powerlive" && powerLiveLoggedIn}
                <div class="px-4 py-3" data-setting="powerlive-hotwords">
                  <h3 class="ui-label">PowerLive 全局词库</h3>
                  <p class="ui-hint mt-0.5 mb-2">
                    所有直播间共用的热词，帮助识别和校对专有名词。直播间专属热词请在 AI 字幕生成窗口的「直播间词库」中设置。
                  </p>
                  <PowerLiveHotwords bind:hotwords={setting_model.powerlive_hotwords} />
                </div>
                <div class="px-4 py-3" data-setting="powerlive-sentence-length">
                  <div class="flex items-center justify-between gap-6">
                    <div>
                      <h3 class="ui-label">每条字幕最多字数</h3>
                      <p class="ui-hint mt-0.5">
                        PowerLive 按这个长度切分字幕，数值小时每条更短、更适合竖屏，范围 4–50
                      </p>
                    </div>
                    <PowerLiveSentenceLength bind:value={setting_model.powerlive_sentence_max_length} />
                  </div>
                </div>
              {/if}
              <!-- Whisper Model Path -->
              {#if setting_model.subtitle_generator_type === "whisper" || setting_model.subtitle_generator_type === "whisper_online"}
                {#if setting_model.subtitle_generator_type === "whisper"}
                  <div class="px-4 py-3" data-setting="whisper-model">
                    <div class="flex flex-wrap items-center justify-between gap-4">
                      <div>
                        <h3 class="ui-label">Whisper 模型路径</h3>
                        <p class="ui-hint mt-0.5 break-all">
                          {#if TAURI_ENV}
                            {setting_model.whisper_model || "未设置"}
                          {:else}
                            填写服务端可读取的模型文件路径。使用 Docker 时，请填写容器内的路径。
                          {/if}
                          <span class="block mt-1"
                            >可前往 <a
                              href="https://huggingface.co/ggerganov/whisper.cpp/tree/main"
                              class="text-accent-fg hover:underline"
                              target="_blank"
                              rel="noopener noreferrer">ggerganov/whisper.cpp</a
                            > 下载模型文件</span
                          >
                        </p>
                      </div>
                      {#if TAURI_ENV}
                        <button class="ui-btn" disabled={whisperModelSaving} onclick={browseWhisperModel}>变更</button>
                      {:else}
                        <form class="flex max-w-full items-center gap-2" onsubmit={(event) => {
                          event.preventDefault();
                          void saveWhisperModel(whisperModelDraft.trim());
                        }}>
                          <input
                            class="ui-input min-w-0 flex-1"
                            aria-label="Whisper 模型路径"
                            placeholder="/app/whisper_model.bin"
                            bind:value={whisperModelDraft}
                            oninput={() => whisperModelError = ""}
                            disabled={whisperModelSaving}
                          />
                          <button type="submit" class="ui-btn" disabled={whisperModelSaving || !whisperModelDraft.trim() || whisperModelDraft.trim() === setting_model.whisper_model}>
                            保存
                          </button>
                        </form>
                      {/if}
                    </div>
                    {#if whisperModelError}<p class="ui-hint mt-1 text-danger-fg" role="alert">{whisperModelError}</p>{/if}
                  </div>
                {/if}
                <!-- OpenAI API Settings -->
                {#if setting_model.subtitle_generator_type === "whisper_online"}
                  <div class="px-4 py-3" data-setting="whisper-endpoint">
                    <div class="setting-field">
                      <div>
                        <h3 class="ui-label">
                          OpenAI API 端点
                        </h3>
                        <p class="ui-hint mt-0.5">
                          设置 OpenAI API 的端点地址，默认为官方地址
                        </p>
                      </div>
                      <div class="flex items-center space-x-2">
                        <input
                          type="text"
                          class="ui-input w-full"
                          bind:value={setting_model.openai_api_endpoint}
                          onchange={async () => {
                            await invoke("update_openai_api_endpoint", {
                              openaiApiEndpoint:
                                setting_model.openai_api_endpoint,
                            });
                          }}
                          placeholder="https://api.openai.com/v1"
                        />
                      </div>
                    </div>
                  </div>
                  <div class="px-4 py-3" data-setting="whisper-api-key">
                    <div class="setting-field">
                      <div>
                        <h3 class="ui-label">
                          OpenAI API 密钥
                        </h3>
                        <p class="ui-hint mt-0.5">
                          设置 OpenAI API 的访问密钥
                        </p>
                      </div>
                      <div class="flex items-center space-x-2">
                        <input
                          type="password"
                          class="ui-input w-full"
                          bind:value={setting_model.openai_api_key}
                          onchange={async () => {
                            await invoke("update_openai_api_key", {
                              openaiApiKey: setting_model.openai_api_key,
                            });
                          }}
                          placeholder="sk-..."
                        />
                      </div>
                    </div>
                  </div>
                {/if}
                  <div class="px-4 py-3" data-setting="whisper-prompt">
                    <div class="setting-field">
                      <div>
                        <h3 class="ui-label">
                          Whisper 提示词
                        </h3>
                        <p class="ui-hint mt-0.5">
                          生成字幕时使用的提示词，尽量简洁明了，提示音频内容偏向的领域以及字幕的风格
                        </p>
                      </div>
                      <div class="flex items-center space-x-2">
                        <input
                          type="text"
                          class="ui-input w-full"
                          bind:value={setting_model.whisper_prompt}
                          onchange={async () => {
                            await invoke("update_whisper_prompt", {
                              whisperPrompt: setting_model.whisper_prompt,
                            });
                          }}
                        />
                      </div>
                    </div>
                  </div>
                <!-- Whisper Language -->
                <div class="px-4 py-3" data-setting="whisper-language">
                  <div class="setting-field">
                    <div>
                      <h3 class="ui-label">
                        Whisper 语言
                      </h3>
                      <p class="ui-hint mt-0.5">
                        生成字幕时使用的语言，默认自动识别
                      </p>
                    </div>
                    <div class="flex items-center space-x-2">
                      <input
                        type="text"
                        class="ui-input w-full"
                        bind:value={setting_model.whisper_language}
                        onchange={async () => {
                          await invoke("update_whisper_language", {
                            whisperLanguage: setting_model.whisper_language,
                          });
                        }}
                      />
                    </div>
                  </div>
                </div>
              {/if}
            </div>
          </div>

          <!-- Clip Name Format Settings -->
          <div class="space-y-3">
            {@render sectionHeading("clip-naming")}
            <div class="ui-card divide-y divide-line">
              <div class="px-4 py-3" data-setting="clip-name-format">
                <div class="setting-field">
                  <div>
                    <h3 class="ui-label">
                      文件名格式
                    </h3>
                    <div class="relative mt-0.5 flex items-center space-x-2">
                      <p class="ui-hint">
                        可用标签：{"{title}"}
                        {"{platform}"}
                        {"{room_id}"}
                        {"{live_id}"}
                        {"{x}"}
                        {"{y}"}
                        {"{created_at}"}
                        {"{length}"}
                        {"{note}"}
                      </p>
                      <div
                        class="shrink-0"
                        role="presentation"
                        use:clickOutside={() => (show_clip_name_help = false)}
                        onmouseenter={() => (show_clip_name_help = true)}
                        onmouseleave={() => (show_clip_name_help = false)}
                      >
                        <button
                          type="button"
                          class="text-[11px] text-accent-fg hover:underline"
                          onclick={() =>
                            (show_clip_name_help = !show_clip_name_help)}
                        >
                          详情
                        </button>
                        {#if show_clip_name_help}
                          <div
                            class="ui-menu absolute right-0 top-full z-20 w-96 max-w-full p-3 text-[11px] text-fg-secondary"
                          >
                            <div class="space-y-1">
                              <div>{"{title}"}: 直播标题</div>
                              <div>{"{platform}"}: 平台标识</div>
                              <div>{"{room_id}"}: 房间号</div>
                              <div>{"{live_id}"}: 录播 ID</div>
                              <div>{"{x}"}: 素材起始秒</div>
                              <div>{"{y}"}: 素材结束秒</div>
                              <div>{"{created_at}"}: 创建时间</div>
                              <div>{"{length}"}: 素材时长（秒）</div>
                              <div>{"{note}"}: 备注</div>
                            </div>
                          </div>
                        {/if}
                      </div>
                    </div>
                  </div>
                  <div class="flex items-center space-x-2">
                    <input
                      type="text"
                      class="ui-input w-full"
                      bind:value={setting_model.clip_name_format}
                      onchange={async () => {
                        await invoke("update_clip_name_format", {
                          clipNameFormat: setting_model.clip_name_format,
                        });
                      }}
                    />
                  </div>
                </div>
              </div>
            </div>
          </div>

          <!-- Danmu Style Settings -->
          <div class="space-y-3">
            {@render sectionHeading("danmu")}
            <div class="ui-card divide-y divide-line">
              <!-- Font Size -->
              <div class="px-4 py-3" data-setting="danmu-font-size">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      字体大小
                    </h3>
                    <p class="ui-hint mt-0.5">
                      设置预览和压制时的弹幕字体大小
                    </p>
                  </div>
                  <div class="flex items-center space-x-2">
                    <input
                      type="number"
                      class="ui-input w-24"
                      bind:value={setting_model.danmu_ass_options.font_size}
                      onblur={update_danmu_ass_options}
                      min="12"
                      max="72"
                      step="1"
                    />
                  </div>
                </div>
              </div>
              <!-- Opacity -->
              <div class="px-4 py-3" data-setting="danmu-opacity">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      不透明度
                    </h3>
                    <p class="ui-hint mt-0.5">
                      设置预览和压制时的弹幕不透明度，范围
                      0.0-1.0，0.0为完全透明，1.0为完全不透明
                    </p>
                  </div>
                  <div class="flex items-center space-x-2">
                    <input
                      type="number"
                      class="ui-input w-24"
                      bind:value={setting_model.danmu_ass_options.opacity}
                      onblur={update_danmu_ass_options}
                      min="0.0"
                      max="1.0"
                      step="0.1"
                    />
                  </div>
                </div>
              </div>
              <div class="px-4 py-3" data-setting="danmu-display-area">
                <div class="flex flex-wrap items-center justify-between gap-3">
                  <div>
                    <label class="ui-label" for="danmu-display-area">显示区域</label>
                    <p class="ui-hint mt-0.5">从画面顶部向下，允许弹幕使用的高度比例</p>
                  </div>
                  <div class="flex items-center gap-2">
                    <input
                      id="danmu-display-area"
                      type="range"
                      class="w-32 cursor-pointer accent-accent"
                      min="0"
                      max={DANMU_DISPLAY_AREAS.length - 1}
                      step="1"
                      list="danmu-area-stops"
                      bind:value={displayAreaIndex}
                      aria-valuetext={`${DANMU_DISPLAY_AREAS[displayAreaIndex]}%`}
                      onchange={update_danmu_ass_options}
                    />
                    <datalist id="danmu-area-stops">
                      {#each DANMU_DISPLAY_AREAS as area, i}
                        <option value={i} label={`${area}%`}></option>
                      {/each}
                    </datalist>
                    <output for="danmu-display-area" class="w-10 text-right text-sm tabular-nums">{DANMU_DISPLAY_AREAS[displayAreaIndex]}%</output>
                  </div>
                </div>
              </div>
            </div>
            {#if danmuStyleError}
              <p class="text-sm text-danger" role="alert">{danmuStyleError}</p>
            {/if}
          </div>

          <!-- Auto Clip Settings -->
          <div class="space-y-3">
            {@render sectionHeading("auto-generate")}
            <fieldset class="ui-card min-w-0 overflow-hidden" disabled={autoGenerateSaving}>
              <!-- Auto Clip Generation -->
              <div class="px-4 py-3" data-setting="auto-generate">
                <div class="flex items-center justify-between gap-6">
                  <div>
                    <h3 class="ui-label">
                      生成整场录播素材
                    </h3>
                    <p class="ui-hint mt-0.5">
                      直播结束后，自动生成整场录播素材
                    </p>
                  </div>
                  <label class="ui-switch">
                    <input
                      type="checkbox"
                      aria-label="生成整场录播素材"
                      bind:checked={setting_model.auto_generate.enabled}
                      onchange={updateAutoGenerate}
                    />
                    <span></span>
                  </label>
                </div>
              </div>
              <!-- A quiet settings area, not another card inside the card. -->
              {#if setting_model.auto_generate.enabled}
                <div
                  role="group"
                  aria-label="自动生成子选项"
                  class="space-y-4 border-t border-line bg-sunken/30 py-4 pl-6 pr-4 sm:pl-8"
                >
                  <div data-setting="auto-generate-danmu">
                    <div class="flex items-center justify-between gap-4">
                      <div>
                        <h3 class="text-[12px] font-normal text-fg-secondary">
                          压制弹幕
                        </h3>
                        <p class="ui-hint mt-0.5">
                          将弹幕写入视频画面，会增加生成时间
                        </p>
                      </div>
                      <label class="ui-switch">
                        <input
                          type="checkbox"
                          aria-label="整场生成时压制弹幕"
                          bind:checked={setting_model.auto_generate.encode_danmu}
                          onchange={updateAutoGenerate}
                        />
                        <span></span>
                      </label>
                    </div>
                  </div>
                  <div data-setting="auto-generate-encoding">
                    <RenderSettingsFields
                      layout="rows"
                      showHint={false}
                      bind:value={setting_model.auto_generate.render_settings}
                      disabled={autoGenerateSaving}
                      onChange={updateAutoGenerate}
                    />
                  </div>
                  <p class="ui-hint">
                    素材会按以上设置重新编码；使用原分辨率时，统一到像素面积最大的片段尺寸（面积相同取首个）。预设分辨率使用标注的固定横屏尺寸；素材等比缩放并补黑边，不拉伸、不裁切。修改自动保存，仅影响之后创建的任务。
                  </p>
                </div>
              {/if}
            </fieldset>
            {#if autoGenerateError}
              <div class="flex flex-wrap items-center gap-2">
                <p class="text-[12px] text-danger-fg" role="alert">{autoGenerateError}</p>
                <button class="ui-btn ui-btn-sm" onclick={updateAutoGenerate} disabled={autoGenerateSaving}>
                  重试保存
                </button>
              </div>
            {:else if autoGenerateSaving}
              <p class="ui-hint" role="status">正在保存自动生成设置…</p>
            {/if}
          </div>
        {/if}
      </div>
    </div>
  </div>
</div>

{#if showStorageSettings}
  <RecordingStorageSettings onclose={() => showStorageSettings = false} />
{/if}

<style>
  .settings-scroll {
    position: relative;
    container-type: inline-size;
  }

  .setting-field {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    align-items: center;
    gap: 8px;
  }

  @container (min-width: 44rem) {
    .setting-field {
      grid-template-columns: minmax(0, 1fr) 24rem;
      gap: 24px;
    }
  }

  /* Option rows sit flush in rounded cards; round their highlight to match. */
  .divide-y > [data-setting]:first-child {
    border-top-left-radius: inherit;
    border-top-right-radius: inherit;
  }

  .divide-y > [data-setting]:last-child {
    border-bottom-left-radius: inherit;
    border-bottom-right-radius: inherit;
  }
</style>
