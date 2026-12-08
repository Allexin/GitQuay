import { useEffect, useState } from "react";
import type { AppError, AppInfo } from "./bindings";
import { detectInitialLocale, getMessages, type Locale } from "./i18n";
import { loadAppInfo } from "./lib/appInfo";

interface ShellState {
  loading: boolean;
  info: AppInfo | null;
  error: AppError | null;
  isFallbackError: boolean;
  isDesktopRuntime: boolean;
}

export interface AppProps {
  initialLocale?: Locale;
}

export default function App({ initialLocale }: AppProps = {}) {
  const [locale, setLocale] = useState<Locale>(() => initialLocale ?? detectInitialLocale());
  const [state, setState] = useState<ShellState>({
    loading: true,
    info: null,
    error: null,
    isFallbackError: false,
    isDesktopRuntime: false,
  });

  const t = getMessages(locale);

  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  useEffect(() => {
    let active = true;

    void loadAppInfo().then((result) => {
      if (!active) return;
      setState({
        loading: false,
        info: result.info,
        error: result.error,
        isFallbackError: result.isFallbackError,
        isDesktopRuntime: result.isDesktopRuntime,
      });
    });

    return () => {
      active = false;
    };
  }, []);

  return (
    <main className="min-h-screen bg-slate-950 text-slate-100 flex items-center justify-center p-6">
      <section className="w-full max-w-lg rounded-xl border border-slate-800 bg-slate-900/80 p-6 shadow-xl">
        <header className="flex items-start justify-between gap-4 border-b border-slate-800 pb-4">
          <div>
            <h1 className="text-2xl font-semibold tracking-tight text-sky-400">
              {state.info?.name ?? t.appName}
            </h1>
            <p className="text-sm text-slate-400">{t.appTagline}</p>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            {state.info && (
              <span className="rounded-full bg-slate-800 px-3 py-1 text-xs font-mono text-sky-300">
                v{state.info.version}
              </span>
            )}
            <div
              role="group"
              aria-label={t.languageLabel}
              className="inline-flex rounded-md border border-slate-700 bg-slate-950 p-0.5 text-xs"
            >
              {(["en", "ru"] as const).map((code) => (
                <button
                  key={code}
                  type="button"
                  onClick={() => setLocale(code)}
                  aria-pressed={locale === code}
                  className={
                    locale === code
                      ? "rounded px-2 py-0.5 font-medium bg-sky-500/20 text-sky-300"
                      : "rounded px-2 py-0.5 text-slate-400 hover:text-slate-200"
                  }
                >
                  {code.toUpperCase()}
                </button>
              ))}
            </div>
          </div>
        </header>

        <div className="mt-4 space-y-3 text-sm">
          {state.loading && <p className="text-slate-400">{t.loadingMetadata}</p>}

          {!state.loading && state.info && (
            <dl className="grid grid-cols-2 gap-3 rounded-lg bg-slate-950/60 p-4 border border-slate-800/80">
              <div>
                <dt className="text-xs uppercase tracking-wider text-slate-500">
                  {t.runtimeLabel}
                </dt>
                <dd className="mt-1 font-mono text-slate-200">
                  {state.isDesktopRuntime ? t.runtimeDesktop : t.runtimeBrowser}
                </dd>
              </div>
              <div>
                <dt className="text-xs uppercase tracking-wider text-slate-500">
                  {t.platformLabel}
                </dt>
                <dd className="mt-1 font-mono text-slate-200">
                  {state.info.os} / {state.info.arch}
                </dd>
              </div>
            </dl>
          )}

          {!state.loading && state.error && (
            <div
              role="alert"
              className="rounded-lg border border-rose-800/80 bg-rose-950/50 p-4 text-rose-200"
            >
              <p className="font-medium">
                {state.isFallbackError ? t.ipcErrorTitle : state.error.title}
              </p>
              <p className="mt-1 text-xs text-rose-300">
                {state.isFallbackError ? t.ipcErrorMessage : state.error.message}
              </p>
            </div>
          )}
        </div>
      </section>
    </main>
  );
}
