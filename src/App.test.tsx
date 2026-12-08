import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "./App";
import type { AppError, AppInfo } from "./bindings";
import { MESSAGES } from "./i18n";
import { BROWSER_FALLBACK_APP_INFO } from "./lib/appInfo";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  isTauri: vi.fn(() => false),
}));

import { invoke, isTauri } from "@tauri-apps/api/core";

describe("App shell, typed IPC bindings, and EN/RU i18n", () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
    document.documentElement.lang = "en";
  });

  it("renders browser fallback metadata in English and sets document lang", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByText(MESSAGES.en.runtimeBrowser)).toBeInTheDocument();
    });
    expect(screen.getByText("GitQuay")).toBeInTheDocument();
    expect(screen.getByText(`v${BROWSER_FALLBACK_APP_INFO.version}`)).toBeInTheDocument();
    expect(screen.getByText("browser / web")).toBeInTheDocument();
    expect(document.documentElement.lang).toBe("en");
    expect(invoke).not.toHaveBeenCalled();
  });

  it("switches between English and Russian locales and updates document lang", async () => {
    vi.mocked(isTauri).mockReturnValue(false);

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByText(MESSAGES.en.appTagline)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole("button", { name: "RU" }));

    expect(screen.getByText(MESSAGES.ru.appTagline)).toBeInTheDocument();
    expect(screen.getByText(MESSAGES.ru.runtimeBrowser)).toBeInTheDocument();
    expect(document.documentElement.lang).toBe("ru");
  });

  it("renders desktop metadata returned through the generated getAppInfo binding", async () => {
    const desktopInfo: AppInfo = {
      name: "GitQuay",
      version: "0.1.0",
      os: "windows",
      arch: "x86_64",
    };
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockResolvedValueOnce(desktopInfo);

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByText(MESSAGES.en.runtimeDesktop)).toBeInTheDocument();
    });
    expect(screen.getByText("windows / x86_64")).toBeInTheDocument();
    expect(invoke).toHaveBeenCalledWith("get_app_info");
  });

  it("renders structured AppError returned by the backend", async () => {
    const appError: AppError = {
      category: "INTERNAL",
      stage: "app.info",
      title: "Metadata Unavailable",
      message: "Backend metadata lookup failed",
      technical: {
        command: "get_app_info",
        exitCode: null,
        stdoutTail: null,
        stderrTail: null,
        filePath: null,
        lockingProcess: null,
      },
      recoveryActions: [],
      recoverable: false,
    };
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockRejectedValueOnce(appError);

    render(<App initialLocale="en" />);

    await waitFor(() => {
      expect(screen.getByRole("alert")).toBeInTheDocument();
    });
    expect(screen.getByText("Metadata Unavailable")).toBeInTheDocument();
    expect(screen.getByText("Backend metadata lookup failed")).toBeInTheDocument();
  });

  it("renders a localized fallback alert and keeps raw string rejections out of the alert", async () => {
    vi.mocked(isTauri).mockReturnValue(true);
    vi.mocked(invoke).mockRejectedValueOnce("Command get_app_info not found");

    render(<App initialLocale="ru" />);

    await waitFor(() => {
      expect(screen.getByRole("alert")).toBeInTheDocument();
    });
    expect(screen.getByText(MESSAGES.ru.ipcErrorTitle)).toBeInTheDocument();
    expect(screen.getByText(MESSAGES.ru.ipcErrorMessage)).toBeInTheDocument();
    expect(screen.queryByText(/Command get_app_info not found/i)).not.toBeInTheDocument();
  });

  it("keeps EN and RU message catalogs in sync", () => {
    const enKeys = Object.keys(MESSAGES.en).sort();
    const ruKeys = Object.keys(MESSAGES.ru).sort();
    expect(ruKeys).toEqual(enKeys);
    for (const key of enKeys) {
      expect(MESSAGES.en[key as keyof typeof MESSAGES.en].trim().length).toBeGreaterThan(0);
      expect(MESSAGES.ru[key as keyof typeof MESSAGES.ru].trim().length).toBeGreaterThan(0);
    }
  });
});
