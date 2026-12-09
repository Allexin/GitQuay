import type { UiLayout } from "../bindings";
import { useI18n } from "../i18n";
import { useWorkspace } from "../store/workspaceStore";
import { ThemeAndLocaleControls } from "./ThemeAndLocaleControls";

function ClassicWireframePreview() {
  return (
    <div
      aria-hidden="true"
      className="h-36 w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-bg)] p-2 flex flex-col gap-1 overflow-hidden"
    >
      {/* Single top tab strip + '+' + Settings */}
      <div className="flex items-center justify-between gap-1 border-b border-[var(--gq-border)] pb-1">
        <div className="flex items-center gap-1">
          <span className="h-2.5 w-11 rounded-t bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)]/40" />
          <span className="h-2.5 w-9 rounded-t bg-[var(--gq-surface-subtle)]" />
          <span className="h-2.5 w-3 rounded bg-[var(--gq-surface-subtle)]" />
        </div>
        <span className="h-2.5 w-8 rounded bg-[var(--gq-surface-subtle)]" />
      </div>
      {/* 1-row project toolbar */}
      <div className="h-3 rounded bg-[var(--gq-surface-elevated)] border border-[var(--gq-border)] px-1 flex items-center justify-between">
        <span className="h-1.5 w-20 rounded bg-[var(--gq-surface-subtle)]" />
        <div className="flex gap-0.5">
          <span className="h-1.5 w-2 rounded bg-[var(--gq-accent)]/40" />
          <span className="h-1.5 w-2 rounded bg-[var(--gq-surface-subtle)]" />
          <span className="h-1.5 w-2 rounded bg-[var(--gq-surface-subtle)]" />
        </div>
      </div>
      {/* 40/60 Split: Left Branch Tree | Right Metadata + Grouped Actions */}
      <div className="grid grid-cols-12 gap-1.5 flex-1 min-h-0">
        <div className="col-span-5 rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] p-1 flex flex-col gap-1">
          <div className="h-2 w-full rounded bg-[var(--gq-surface-elevated)] border border-[var(--gq-border)]" />
          <div className="h-1.5 w-3/4 rounded bg-[var(--gq-accent-soft)]" />
          <div className="h-1.5 w-full rounded bg-[var(--gq-surface-subtle)]" />
          <div className="h-1.5 w-4/5 rounded bg-[var(--gq-surface-subtle)]" />
        </div>
        <div className="col-span-7 rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] p-1 flex flex-col gap-1">
          <div className="h-2 w-full rounded bg-[var(--gq-surface-elevated)]" />
          <div className="h-3 w-full rounded bg-[var(--gq-accent)]/30" />
          <div className="h-2.5 w-full rounded bg-[var(--gq-warning-soft)]" />
          <div className="h-2.5 w-full rounded bg-[var(--gq-success-soft)]" />
        </div>
      </div>
      {/* Bottom status bar with version on right */}
      <div className="h-3 rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-1.5 flex items-center justify-between">
        <div className="flex items-center gap-1">
          <span className="h-1.5 w-1.5 rounded-full bg-[var(--gq-success)]" />
          <span className="h-1.5 w-12 rounded bg-[var(--gq-surface-subtle)]" />
        </div>
        <span className="h-1.5 w-8 rounded bg-[var(--gq-accent-soft)]" />
      </div>
    </div>
  );
}

function ModernWireframePreview() {
  return (
    <div
      aria-hidden="true"
      className="h-36 w-full rounded-lg border border-[var(--gq-border)] bg-[var(--gq-bg)] p-2 flex gap-1.5 overflow-hidden"
    >
      {/* Left workspace sidebar */}
      <div className="w-16 shrink-0 rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] p-1.5 flex flex-col gap-1">
        <span className="h-3 w-full rounded bg-[var(--gq-accent-soft)]" />
        <span className="h-2 w-10 rounded bg-[var(--gq-surface-subtle)] mt-1" />
        <span className="h-2 w-12 rounded bg-[var(--gq-surface-subtle)]" />
        <span className="h-2 w-9 rounded bg-[var(--gq-surface-subtle)]" />
        <span className="h-2 w-11 rounded bg-[var(--gq-surface-subtle)] mt-auto" />
      </div>
      {/* Main column: Header + Full pane + Drawer */}
      <div className="flex-1 flex flex-col gap-1.5 min-w-0">
        <div className="h-5 rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] px-1.5 flex items-center justify-between">
          <span className="h-2.5 w-14 rounded bg-[var(--gq-accent-soft)]" />
          <div className="flex gap-1">
            <span className="h-2.5 w-5 rounded-full bg-[var(--gq-success-soft)]" />
            <span className="h-2.5 w-5 rounded-full bg-[var(--gq-warning-soft)]" />
          </div>
        </div>
        <div className="flex-1 rounded border border-[var(--gq-border)] bg-[var(--gq-surface)] p-1.5 grid grid-cols-2 gap-1.5">
          <div className="rounded bg-[var(--gq-surface-elevated)] p-1 flex flex-col gap-1">
            <span className="h-2 w-12 rounded bg-[var(--gq-surface-subtle)]" />
            <span className="h-3 w-full rounded bg-[var(--gq-accent)]/20" />
          </div>
          <div className="rounded bg-[var(--gq-surface-elevated)] p-1 flex flex-col gap-1">
            <span className="h-2 w-10 rounded bg-[var(--gq-surface-subtle)]" />
            <span className="h-3 w-full rounded bg-[var(--gq-success-soft)]" />
          </div>
        </div>
        <div className="h-4 rounded border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-1.5 flex items-center justify-between">
          <span className="h-1.5 w-20 rounded bg-[var(--gq-accent)]/40" />
          <span className="h-2 w-6 rounded bg-[var(--gq-surface-subtle)]" />
        </div>
      </div>
    </div>
  );
}

export function FirstLaunchLayoutPicker() {
  const { t } = useI18n();
  const { appInfo, setLayout } = useWorkspace();

  const handleSelect = (choice: UiLayout) => {
    void setLayout(choice);
  };

  return (
    <main
      data-testid="first-launch-layout-picker"
      className="min-h-screen bg-[var(--gq-bg)] text-[var(--gq-text)] flex flex-col items-center justify-center p-6"
    >
      <div className="w-full max-w-4xl space-y-6">
        <header className="flex flex-wrap items-center justify-between gap-4">
          <div className="flex items-center gap-3">
            <div className="h-10 w-10 rounded-xl bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)]/30 flex items-center justify-center text-[var(--gq-accent-text)] font-bold text-lg">
              GQ
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h1 className="text-xl font-semibold tracking-tight">
                  {appInfo?.name ?? t.appName}
                </h1>
                {appInfo && (
                  <span className="rounded-full bg-[var(--gq-surface-subtle)] px-2.5 py-0.5 text-xs font-mono text-[var(--gq-accent-text)]">
                    v{appInfo.version}
                  </span>
                )}
              </div>
            </div>
          </div>
          <ThemeAndLocaleControls />
        </header>

        <section className="rounded-2xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-6 sm:p-8 shadow-xl space-y-6">
          <div className="space-y-2 text-center max-w-2xl mx-auto">
            <span className="inline-block rounded-full bg-[var(--gq-accent-soft)] px-3 py-1 text-xs font-medium text-[var(--gq-accent-text)]">
              {t.pickerBadge}
            </span>
            <h2 className="text-2xl font-semibold tracking-tight">{t.pickerTitle}</h2>
            <p className="text-sm text-[var(--gq-text-muted)]">{t.pickerSubtitle}</p>
          </div>

          <div className="grid grid-cols-1 md:grid-cols-2 gap-5">
            {/* Classic Layout Card */}
            <article
              data-testid="layout-card-classic"
              className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-5 flex flex-col gap-4 hover:border-[var(--gq-accent)] transition-colors"
            >
              <ClassicWireframePreview />
              <div className="space-y-2 flex-1">
                <div className="flex items-center justify-between gap-2">
                  <h3 className="text-lg font-semibold">{t.pickerClassicTitle}</h3>
                  <span className="rounded-md bg-[var(--gq-surface-subtle)] px-2 py-0.5 text-xs text-[var(--gq-text-muted)]">
                    {t.pickerClassicBadge}
                  </span>
                </div>
                <p className="text-sm text-[var(--gq-text-muted)]">{t.pickerClassicDescription}</p>
                <ul className="space-y-1 text-xs text-[var(--gq-text-muted)] pt-1">
                  <li>• {t.pickerClassicBullet1}</li>
                  <li>• {t.pickerClassicBullet2}</li>
                  <li>• {t.pickerClassicBullet3}</li>
                </ul>
              </div>
              <button
                type="button"
                onClick={() => handleSelect("classic")}
                className="w-full rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-4 py-2.5 text-sm font-medium text-[var(--gq-text)] transition-colors cursor-pointer"
              >
                {t.pickerClassicAction}
              </button>
            </article>

            {/* Modern Layout Card */}
            <article
              data-testid="layout-card-modern"
              className="rounded-xl border-2 border-[var(--gq-accent)]/60 bg-[var(--gq-surface-elevated)] p-5 flex flex-col gap-4 hover:border-[var(--gq-accent)] transition-colors"
            >
              <ModernWireframePreview />
              <div className="space-y-2 flex-1">
                <div className="flex items-center justify-between gap-2">
                  <h3 className="text-lg font-semibold">{t.pickerModernTitle}</h3>
                  <span className="rounded-md bg-[var(--gq-accent-soft)] px-2 py-0.5 text-xs font-medium text-[var(--gq-accent-text)]">
                    {t.pickerModernBadge}
                  </span>
                </div>
                <p className="text-sm text-[var(--gq-text-muted)]">{t.pickerModernDescription}</p>
                <ul className="space-y-1 text-xs text-[var(--gq-text-muted)] pt-1">
                  <li>• {t.pickerModernBullet1}</li>
                  <li>• {t.pickerModernBullet2}</li>
                  <li>• {t.pickerModernBullet3}</li>
                </ul>
              </div>
              <button
                type="button"
                onClick={() => handleSelect("modern")}
                className="w-full rounded-lg bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] px-4 py-2.5 text-sm font-medium text-white dark:text-slate-950 transition-colors cursor-pointer"
              >
                {t.pickerModernAction}
              </button>
            </article>
          </div>

          <p className="text-center text-xs text-[var(--gq-text-subtle)]">{t.pickerSwitchNote}</p>
        </section>
      </div>
    </main>
  );
}
