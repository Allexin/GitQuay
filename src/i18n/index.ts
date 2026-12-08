import { MESSAGES, type Locale, type Messages } from "./messages";

export { MESSAGES, type Locale, type Messages };

/**
 * Detects the initial UI locale from a BCP-47 language tag (defaults to `"en"`).
 */
export function detectInitialLocale(
  language: string | undefined = typeof navigator !== "undefined" ? navigator.language : undefined,
): Locale {
  if (language && language.toLowerCase().startsWith("ru")) {
    return "ru";
  }
  return "en";
}

export function getMessages(locale: Locale): Messages {
  return MESSAGES[locale];
}
