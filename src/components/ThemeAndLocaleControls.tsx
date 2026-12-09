import type { ThemeMode } from "../bindings";
import { useI18n, type Locale } from "../i18n";
import { useWorkspace } from "../store/workspaceStore";

export interface ThemeAndLocaleControlsProps {
  compact?: boolean;
}

export function ThemeAndLocaleControls({ compact = false }: ThemeAndLocaleControlsProps) {
  const { t, locale } = useI18n();
  const { themeMode, setThemeMode, setLocale } = useWorkspace();

  const themes: Array<{ mode: ThemeMode; label: string }> = [
    { mode: "dark", label: t.themeDark },
    { mode: "light", label: t.themeLight },
  ];

  const locales: Locale[] = ["en", "ru"];

  return (
    <div className="inline-flex items-center gap-2 shrink-0">
      <div
        role="group"
        aria-label={t.themeLabel}
        className="inline-flex rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-0.5 text-xs"
      >
        {themes.map((item) => {
          const active = themeMode === item.mode;
          return (
            <button
              key={item.mode}
              type="button"
              onClick={() => void setThemeMode(item.mode)}
              aria-pressed={active}
              className={
                active
                  ? "rounded px-2 py-0.5 font-medium bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] transition-colors"
                  : "rounded px-2 py-0.5 text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] transition-colors"
              }
            >
              {compact ? item.label : item.label}
            </button>
          );
        })}
      </div>

      <div
        role="group"
        aria-label={t.languageLabel}
        className="inline-flex rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] p-0.5 text-xs"
      >
        {locales.map((code) => {
          const active = locale === code;
          return (
            <button
              key={code}
              type="button"
              onClick={() => void setLocale(code)}
              aria-pressed={active}
              className={
                active
                  ? "rounded px-2 py-0.5 font-medium bg-[var(--gq-accent-soft)] text-[var(--gq-accent-text)] transition-colors"
                  : "rounded px-2 py-0.5 text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] transition-colors"
              }
            >
              {code.toUpperCase()}
            </button>
          );
        })}
      </div>
    </div>
  );
}
