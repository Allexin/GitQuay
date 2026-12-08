import { isTauri } from "@tauri-apps/api/core";
import { commands, type AppError, type AppInfo, type Result } from "../bindings";
import { normalizeIpcError } from "./errors";

export const BROWSER_FALLBACK_APP_INFO: AppInfo = {
  name: "GitQuay",
  version: "0.1.0",
  os: "browser",
  arch: "web",
};

export interface AppInfoLoadResult {
  info: AppInfo | null;
  error: AppError | null;
  isFallbackError: boolean;
  isDesktopRuntime: boolean;
}

/**
 * Fetches application metadata through the generated `tauri-specta` IPC binding.
 * Falls back cleanly when running in a plain browser or unit-test environment
 * without the Tauri runtime, and normalizes unvalidated or string IPC rejections
 * into a sanitized [`AppError`].
 */
export async function loadAppInfo(
  invokeGetAppInfo: () => Promise<Result<AppInfo, AppError>> = commands.getAppInfo,
  inTauri: boolean = isTauri(),
): Promise<AppInfoLoadResult> {
  if (!inTauri) {
    return {
      info: BROWSER_FALLBACK_APP_INFO,
      error: null,
      isFallbackError: false,
      isDesktopRuntime: false,
    };
  }

  try {
    const result = await invokeGetAppInfo();
    if (result.status === "ok") {
      return {
        info: result.data,
        error: null,
        isFallbackError: false,
        isDesktopRuntime: true,
      };
    }

    const normalized = normalizeIpcError(result.error, "app.info", "get_app_info");
    return {
      info: null,
      error: normalized.error,
      isFallbackError: normalized.isFallback,
      isDesktopRuntime: true,
    };
  } catch (err: unknown) {
    const normalized = normalizeIpcError(err, "app.info", "get_app_info");
    return {
      info: null,
      error: normalized.error,
      isFallbackError: normalized.isFallback,
      isDesktopRuntime: true,
    };
  }
}
