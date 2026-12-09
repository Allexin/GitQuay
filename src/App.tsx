import { ExitGuardDialog } from "./components/ExitGuardDialog";
import { FirstLaunchLayoutPicker } from "./components/FirstLaunchLayoutPicker";
import { McpUiOrchestrator } from "./components/McpUiOrchestrator";
import { StructuredErrorBannerList } from "./components/StructuredErrorBanner";
import type { Locale } from "./i18n";
import { useI18n } from "./i18n";
import { ClassicLayout } from "./layouts/ClassicLayout";
import { ModernLayout } from "./layouts/ModernLayout";
import { resolveDevDemoInitialState } from "./lib/devDemo";
import {
  useWorkspace,
  WorkspaceProvider,
  type WorkspaceInitialState,
} from "./store/workspaceStore";

export interface AppProps {
  initialLocale?: Locale;
  initialState?: WorkspaceInitialState;
}

function AppShellContent() {
  const { t } = useI18n();
  const {
    loading,
    layout,
    errors,
    settingsLoadError,
    settingsLocked,
    retryLoadSettings,
    resetSettingsToDefaults,
  } = useWorkspace();

  if (loading) {
    return (
      <main className="min-h-screen bg-[var(--gq-bg)] text-[var(--gq-text)] flex items-center justify-center p-6">
        <div className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] px-6 py-4 text-sm text-[var(--gq-text-muted)] shadow-lg">
          {t.loadingMetadata}
        </div>
      </main>
    );
  }

  // Never allow First-Launch Picker to overwrite an unreadable or corrupt settings.json.
  if (settingsLocked && settingsLoadError) {
    return (
      <main
        data-testid="settings-load-error-screen"
        className="min-h-screen bg-[var(--gq-bg)] text-[var(--gq-text)] flex items-center justify-center p-6"
      >
        <div className="w-full max-w-2xl space-y-4">
          <StructuredErrorBannerList />
          <section className="rounded-2xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 space-y-4 shadow-xl">
            <h1 className="text-lg font-semibold">{t.settingsLoadErrorTitle}</h1>
            <p className="text-sm text-[var(--gq-text-muted)]">{t.settingsLoadErrorDescription}</p>
            <div className="flex flex-wrap items-center gap-3">
              <button
                type="button"
                onClick={() => void retryLoadSettings()}
                className="rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
              >
                {t.settingsRetryLoad}
              </button>
              <button
                type="button"
                onClick={() => void resetSettingsToDefaults()}
                className="rounded-lg border border-rose-500/50 bg-rose-500/10 hover:bg-rose-500/20 px-4 py-2 text-xs font-medium text-rose-700 dark:text-rose-200 cursor-pointer"
              >
                {t.settingsResetDefaults}
              </button>
            </div>
          </section>
        </div>
      </main>
    );
  }

  if (layout === null) {
    return (
      <div className="min-h-screen bg-[var(--gq-bg)] text-[var(--gq-text)]">
        {errors.length > 0 && (
          <div className="max-w-4xl mx-auto px-6 pt-4">
            <StructuredErrorBannerList />
          </div>
        )}
        <FirstLaunchLayoutPicker />
      </div>
    );
  }

  return (
    <>
      {layout === "classic" ? <ClassicLayout /> : <ModernLayout />}
      <McpUiOrchestrator />
      <ExitGuardDialog />
    </>
  );
}

export default function App({ initialLocale, initialState }: AppProps = {}) {
  const devDemoState =
    import.meta.env.DEV && !initialState ? resolveDevDemoInitialState() : undefined;
  const baseState = initialState ?? devDemoState;
  const mergedInitialState: WorkspaceInitialState | undefined =
    initialLocale || baseState
      ? {
          ...baseState,
          locale: initialLocale ?? baseState?.locale,
        }
      : undefined;

  return (
    <WorkspaceProvider initialState={mergedInitialState}>
      <AppShellContent />
    </WorkspaceProvider>
  );
}
