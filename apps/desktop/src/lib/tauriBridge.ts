import { invoke } from "@tauri-apps/api/core";

type MockBridge = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;

declare global {
  interface Window {
    __UPOW_MOCK_BRIDGE__?: MockBridge;
  }
}

/**
 * Calls Tauri IPC normally, or delegates to an explicit Playwright mock bridge
 * when running visual/interaction tests outside a Tauri shell.
 */
export async function callBackend<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (typeof window !== "undefined" && typeof window.__UPOW_MOCK_BRIDGE__ === "function") {
    return (await window.__UPOW_MOCK_BRIDGE__(cmd, args)) as T;
  }
  return await invoke<T>(cmd, args);
}
