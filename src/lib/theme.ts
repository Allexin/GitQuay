import type { ThemeMode } from "../bindings";

export type ResolvedTheme = "dark" | "light";

/**
 * Resolves a [`ThemeMode`] (`"dark" | "light" | "system"`) into a concrete theme.
 */
export function resolveEffectiveTheme(mode: ThemeMode): ResolvedTheme {
  if (mode === "light") {
    return "light";
  }
  if (mode === "dark") {
    return "dark";
  }
  if (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-color-scheme: light)").matches
  ) {
    return "light";
  }
  return "dark";
}

/**
 * Applies the resolved theme to `document.documentElement` via both `data-theme`
 * and `.dark`/`.light` classes for Tailwind CSS v4 + CSS custom properties.
 */
export function applyThemeToDocument(mode: ThemeMode): ResolvedTheme {
  const effective = resolveEffectiveTheme(mode);
  if (typeof document !== "undefined") {
    const root = document.documentElement;
    root.dataset.theme = effective;
    root.classList.toggle("dark", effective === "dark");
    root.classList.toggle("light", effective === "light");
  }
  return effective;
}
