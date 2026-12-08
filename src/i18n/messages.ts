export type Locale = "en" | "ru";

export interface Messages {
  appName: string;
  appTagline: string;
  loadingMetadata: string;
  runtimeLabel: string;
  platformLabel: string;
  runtimeDesktop: string;
  runtimeBrowser: string;
  languageLabel: string;
  ipcErrorTitle: string;
  ipcErrorMessage: string;
}

export const MESSAGES: Record<Locale, Messages> = {
  en: {
    appName: "GitQuay",
    appTagline: "Zero-stash desktop Git client with pluggable engine integration",
    loadingMetadata: "Loading application metadata...",
    runtimeLabel: "Runtime",
    platformLabel: "Platform",
    runtimeDesktop: "Tauri Desktop",
    runtimeBrowser: "Browser Preview",
    languageLabel: "Language",
    ipcErrorTitle: "Backend Communication Error",
    ipcErrorMessage:
      "Unable to retrieve application metadata from the desktop backend. Restart GitQuay and try again.",
  },
  ru: {
    appName: "GitQuay",
    appTagline: "Настольный Git-клиент без stash с подключаемой интеграцией движков",
    loadingMetadata: "Загрузка сведений о приложении...",
    runtimeLabel: "Среда выполнения",
    platformLabel: "Платформа",
    runtimeDesktop: "Tauri Desktop",
    runtimeBrowser: "Просмотр в браузере",
    languageLabel: "Язык",
    ipcErrorTitle: "Ошибка связи с приложением",
    ipcErrorMessage:
      "Не удалось получить сведения о приложении от настольного бэкенда. Перезапустите GitQuay и повторите попытку.",
  },
};
