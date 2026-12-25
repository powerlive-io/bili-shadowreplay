import { loadLibModule } from "./ts-module-fixture.mjs";

/**
 * Load invoker.ts against fake Tauri transports. invoker.ts keeps module-level
 * state (static port cache, event listener), so each call loads a fresh copy.
 * Unhandled transports throw, so a test that expects silence fails on contact.
 */
export function loadInvokerModule({
  tauri = false,
  endpoint = "",
  invoke = async (command) => { throw new Error(`unexpected command ${command}`); },
  nativeFetch = async (url) => { throw new Error(`unexpected native fetch ${url}`); },
} = {}) {
  return loadLibModule("invoker", [], {
    "./web-endpoint": { ENDPOINT: endpoint, TAURI_ENV: tauri },
    "@tauri-apps/api/core": { invoke },
    "@tauri-apps/plugin-http": { fetch: nativeFetch },
    "@tauri-apps/plugin-shell": { open: async () => {} },
    "@tauri-apps/plugin-deep-link": { onOpenUrl: async () => {} },
    "./events": { createEventClient: () => ({ listen: async () => () => {} }) },
  });
}
