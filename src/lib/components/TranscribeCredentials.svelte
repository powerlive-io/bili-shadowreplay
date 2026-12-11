<script lang="ts">
  import { invoke } from "../invoker";

  let { provider, configured, onsaved }: {
    provider: "moss" | "tencent";
    configured: boolean;
    onsaved: () => void;
  } = $props();

  let appId = $state("");
  let secretId = $state("");
  let key = $state("");
  let saving = $state(false);
  let error = $state("");
  let ready = $derived(key.trim() && (provider === "moss" || (appId.trim() && secretId.trim())));

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!ready || saving) return;
    saving = true;
    error = "";
    try {
      const credentials = provider === "moss"
        ? { provider, api_key: key }
        : { provider, app_id: appId, secret_id: secretId, secret_key: key };
      await invoke("update_transcribe_credentials", { credentials });
      key = appId = secretId = "";
      onsaved();
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
  }
</script>

<form class="px-4 py-3" data-setting="transcribe-credentials" autocomplete="off" onsubmit={save}>
  <h3 class="ui-label">{provider === "moss" ? "MOSS Pro" : "腾讯云极速版"} 凭据</h3>
  <p class="ui-hint mt-1" role="status">
    {configured ? "已配置。要更换凭据，请重新填写并保存。" : "未配置。请填写已开通语音转写服务的凭据。"}
    密钥保存在运行 BSR 的机器上，不会回显。
  </p>
  <fieldset disabled={saving} class="mt-2 flex flex-wrap items-end gap-2">
    {#if provider === "tencent"}
      <label class="ui-label">AppID<input class="ui-input mt-1 block" required pattern="[0-9]+" inputmode="numeric" bind:value={appId} /></label>
      <label class="ui-label">SecretID<input class="ui-input mt-1 block" required spellcheck={false} bind:value={secretId} /></label>
    {/if}
    <label class="ui-label">
      {provider === "moss" ? "API Key" : "SecretKey"}
      <input class="ui-input mt-1 block" required type="password" autocomplete="new-password" bind:value={key} />
    </label>
    <button type="submit" class="ui-btn" disabled={!ready || saving}>{saving ? "保存中…" : "保存凭据"}</button>
  </fieldset>
  {#if error}<p class="ui-hint mt-1 text-danger-fg" role="alert">{error}</p>{/if}
</form>
