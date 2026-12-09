import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { commands, type SshKeyInfo, type ThemeMode, type UiLayout } from "../bindings";
import { useI18n, type Locale } from "../i18n";
import { copyTextToClipboard } from "../lib/diagnostics";
import { normalizeIpcError } from "../lib/errors";
import { useWorkspace } from "../store/workspaceStore";

export function SettingsView() {
  const { t, locale } = useI18n();
  const {
    appInfo,
    isDesktopRuntime,
    layout,
    themeMode,
    settingsSection,
    setLayout,
    setThemeMode,
    setLocale,
    pushError,
  } = useWorkspace();

  const [sshKeys, setSshKeys] = useState<SshKeyInfo[]>([]);
  const [sshLoading, setSshLoading] = useState(false);
  const [sshGenerating, setSshGenerating] = useState(false);
  const [sshKeyName, setSshKeyName] = useState("id_ed25519");
  const [sshComment, setSshComment] = useState("");
  const [copiedKeyName, setCopiedKeyName] = useState<string | null>(null);

  const loadSshKeys = useCallback(async () => {
    if (!isTauri()) {
      return;
    }
    setSshLoading(true);
    try {
      const res = await commands.listSshKeys(null);
      if (res.status === "ok") {
        setSshKeys(res.data.keys);
      } else {
        const normalized = normalizeIpcError(res.error, "settings.ssh.list", "list_ssh_keys");
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "settings.ssh.list", "list_ssh_keys");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
    } finally {
      setSshLoading(false);
    }
  }, [pushError]);

  useEffect(() => {
    if (isTauri()) {
      void loadSshKeys();
    }
  }, [loadSshKeys, settingsSection]);

  const handleGenerateKey = async () => {
    if (!isTauri()) return;
    setSshGenerating(true);
    try {
      const res = await commands.generateSshKey({
        keyName: sshKeyName.trim() || "id_ed25519",
        comment: sshComment.trim() || null,
        overwrite: false,
      });
      if (res.status === "ok") {
        await loadSshKeys();
      } else {
        const normalized = normalizeIpcError(
          res.error,
          "settings.ssh.generate",
          "generate_ssh_key",
        );
        pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
      }
    } catch (err: unknown) {
      const normalized = normalizeIpcError(err, "settings.ssh.generate", "generate_ssh_key");
      pushError(normalized.error, { isFallback: normalized.isFallback, projectId: null });
    } finally {
      setSshGenerating(false);
    }
  };

  const handleCopyPublicKey = async (key: SshKeyInfo) => {
    if (!key.publicKeyText) return;
    const ok = await copyTextToClipboard(key.publicKeyText);
    if (ok) {
      setCopiedKeyName(key.name);
      setTimeout(() => {
        setCopiedKeyName((curr) => (curr === key.name ? null : curr));
      }, 2000);
    }
  };

  const layouts: Array<{ id: UiLayout; label: string }> = [
    { id: "classic", label: t.layoutClassic },
    { id: "modern", label: t.layoutModern },
  ];

  const themes: Array<{ id: ThemeMode; label: string }> = [
    { id: "dark", label: t.themeDark },
    { id: "light", label: t.themeLight },
    { id: "system", label: t.themeSystem },
  ];

  const locales: Array<{ id: Locale; label: string }> = [
    { id: "en", label: "English (EN)" },
    { id: "ru", label: "Русский (RU)" },
  ];

  return (
    <div data-testid="settings-view" className="max-w-3xl space-y-6">
      <div>
        <h2 className="text-xl font-semibold tracking-tight">{t.settingsTitle}</h2>
        <p className="text-sm text-[var(--gq-text-muted)] mt-1">{t.settingsDescription}</p>
      </div>

      {/* Workspace Layout */}
      <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-4">
        <div>
          <h3 className="text-sm font-semibold">{t.settingsWorkspaceSection}</h3>
          <p className="text-xs text-[var(--gq-text-muted)] mt-1">{t.settingsLayoutDescription}</p>
        </div>
        <div className="flex flex-wrap items-center gap-3">
          <div role="group" aria-label={t.layoutLabel} className="inline-flex gap-2">
            {layouts.map((item) => {
              const active = layout === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-pressed={active}
                  onClick={() => void setLayout(item.id)}
                  className={
                    active
                      ? "rounded-lg bg-[var(--gq-accent)] px-4 py-2 text-xs font-semibold text-white dark:text-slate-950 cursor-pointer"
                      : "rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-4 py-2 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
                  }
                >
                  {item.label}
                </button>
              );
            })}
          </div>
          <button
            type="button"
            onClick={() => void setLayout(null)}
            className="rounded-lg border border-[var(--gq-border)] px-3 py-2 text-xs text-[var(--gq-text-muted)] hover:text-[var(--gq-text)] hover:bg-[var(--gq-surface-subtle)] cursor-pointer"
          >
            {t.settingsOpenPickerAgain}
          </button>
        </div>
      </section>

      {/* Theme & Language */}
      <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-5">
        <h3 className="text-sm font-semibold">{t.settingsAppearanceSection}</h3>

        <div className="space-y-2">
          <p className="text-xs font-medium">{t.themeLabel}</p>
          <p className="text-xs text-[var(--gq-text-muted)]">{t.settingsThemeDescription}</p>
          <div role="group" aria-label={t.themeLabel} className="inline-flex gap-2">
            {themes.map((item) => {
              const active = themeMode === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-pressed={active}
                  onClick={() => void setThemeMode(item.id)}
                  className={
                    active
                      ? "rounded-lg bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)] px-3.5 py-1.5 text-xs font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                      : "rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
                  }
                >
                  {item.label}
                </button>
              );
            })}
          </div>
        </div>

        <div className="space-y-2">
          <p className="text-xs font-medium">{t.languageLabel}</p>
          <p className="text-xs text-[var(--gq-text-muted)]">{t.settingsLanguageDescription}</p>
          <div role="group" aria-label={t.languageLabel} className="inline-flex gap-2">
            {locales.map((item) => {
              const active = locale === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  aria-pressed={active}
                  onClick={() => void setLocale(item.id)}
                  className={
                    active
                      ? "rounded-lg bg-[var(--gq-accent-soft)] border border-[var(--gq-accent)] px-3.5 py-1.5 text-xs font-semibold text-[var(--gq-accent-text)] cursor-pointer"
                      : "rounded-lg border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-3.5 py-1.5 text-xs font-medium text-[var(--gq-text)] cursor-pointer"
                  }
                >
                  {item.label}
                </button>
              );
            })}
          </div>
        </div>
      </section>

      {/* SSH Key Manager */}
      <section
        data-testid="settings-ssh-key-manager"
        data-focused={settingsSection === "ssh" ? "true" : "false"}
        className={`rounded-xl border bg-[var(--gq-surface)] p-5 space-y-4 ${
          settingsSection === "ssh"
            ? "border-[var(--gq-accent)] ring-1 ring-[var(--gq-accent)]/40"
            : "border-[var(--gq-border)]"
        }`}
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="text-sm font-semibold">{t.settingsSshSection}</h3>
            <p className="text-xs text-[var(--gq-text-muted)] mt-1">{t.settingsSshDescription}</p>
          </div>
          <button
            type="button"
            disabled={sshLoading}
            onClick={() => void loadSshKeys()}
            className="rounded-md border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
          >
            {t.sshRefreshKeys}
          </button>
        </div>

        {sshLoading ? (
          <p className="text-xs text-[var(--gq-text-muted)]">{t.sshKeysLoading}</p>
        ) : sshKeys.length === 0 ? (
          <p className="text-xs text-[var(--gq-text-muted)]">{t.sshKeysEmpty}</p>
        ) : (
          <ul className="space-y-2 text-xs">
            {sshKeys.map((key) => (
              <li
                key={key.privateKeyPath}
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--gq-border)] bg-[var(--gq-surface-elevated)] px-3 py-2"
              >
                <div className="min-w-0">
                  <p className="font-mono font-medium">
                    {key.name} <span className="text-[var(--gq-text-subtle)]">({key.keyType})</span>
                  </p>
                  <p className="text-[11px] font-mono text-[var(--gq-text-subtle)] truncate">
                    {key.privateKeyPath}
                  </p>
                </div>
                {key.publicKeyText && (
                  <button
                    type="button"
                    onClick={() => void handleCopyPublicKey(key)}
                    className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface)] hover:bg-[var(--gq-surface-subtle)] px-2.5 py-1 text-xs cursor-pointer"
                  >
                    {copiedKeyName === key.name ? t.copied : t.sshCopyPublicKey}
                  </button>
                )}
              </li>
            ))}
          </ul>
        )}

        <div className="flex flex-wrap items-end gap-2 pt-2 border-t border-[var(--gq-border)]">
          <label className="space-y-1 text-xs">
            <span className="block text-[var(--gq-text-subtle)]">{t.sshKeyNameLabel}</span>
            <input
              type="text"
              value={sshKeyName}
              onChange={(e) => setSshKeyName(e.target.value)}
              className="rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs font-mono"
            />
          </label>
          <label className="space-y-1 text-xs flex-1 min-w-40">
            <span className="block text-[var(--gq-text-subtle)]">{t.sshCommentLabel}</span>
            <input
              type="text"
              value={sshComment}
              onChange={(e) => setSshComment(e.target.value)}
              placeholder={t.dashboardEmailPlaceholder}
              className="w-full rounded-md border border-[var(--gq-border-strong)] bg-[var(--gq-surface-elevated)] px-2.5 py-1.5 text-xs font-mono"
            />
          </label>
          <button
            type="button"
            disabled={sshGenerating}
            onClick={() => void handleGenerateKey()}
            className="rounded-md bg-[var(--gq-accent)] hover:bg-[var(--gq-accent-hover)] disabled:opacity-50 px-3 py-1.5 text-xs font-medium text-white dark:text-slate-950 cursor-pointer"
          >
            {sshGenerating ? t.sshGeneratingKey : t.sshGenerateKey}
          </button>
        </div>
      </section>

      {/* About / Runtime */}
      {appInfo && (
        <section className="rounded-xl border border-[var(--gq-border)] bg-[var(--gq-surface)] p-5 space-y-3">
          <h3 className="text-sm font-semibold">{t.settingsAboutSection}</h3>
          <dl className="grid grid-cols-2 sm:grid-cols-3 gap-3 text-xs">
            <div>
              <dt className="text-[var(--gq-text-subtle)]">{t.appName}</dt>
              <dd className="mt-0.5 font-mono">v{appInfo.version}</dd>
            </div>
            <div>
              <dt className="text-[var(--gq-text-subtle)]">{t.runtimeLabel}</dt>
              <dd className="mt-0.5 font-mono">
                {isDesktopRuntime ? t.runtimeDesktop : t.runtimeBrowser}
              </dd>
            </div>
            <div>
              <dt className="text-[var(--gq-text-subtle)]">{t.platformLabel}</dt>
              <dd className="mt-0.5 font-mono">
                {appInfo.os} / {appInfo.arch}
              </dd>
            </div>
          </dl>
        </section>
      )}
    </div>
  );
}
