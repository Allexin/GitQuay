import { MESSAGES, type Locale, type Messages } from "./messages";

export { MESSAGES, type Locale, type Messages };
export { I18nProvider, useI18n } from "./I18nContext";
export {
  localizeAdapterActionByKey,
  localizeAdapterActionLabel,
  localizeAdapterDisabledReason,
  localizeAdapterName,
  localizeOperationMessage,
  localizeOperationPhase,
  localizeOperationTitle,
  type LocalizableOperation,
} from "./localize";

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

/**
 * Formats an ISO-8601 timestamp into a concise localized relative age string.
 */
export function formatRelativeAge(
  isoTimestamp: string,
  messages: Messages,
  nowMs: number = Date.now(),
): string {
  const parsed = Date.parse(isoTimestamp);
  if (Number.isNaN(parsed)) {
    return isoTimestamp;
  }
  const diffSecs = Math.max(0, Math.floor((nowMs - parsed) / 1000));
  if (diffSecs < 60) {
    return messages.timeJustNow;
  }
  const diffMins = Math.floor(diffSecs / 60);
  if (diffMins < 60) {
    return messages.timeMinutesAgo.replace("{n}", String(diffMins));
  }
  const diffHours = Math.floor(diffMins / 60);
  if (diffHours < 24) {
    return messages.timeHoursAgo.replace("{n}", String(diffHours));
  }
  const diffDays = Math.floor(diffHours / 24);
  return messages.timeDaysAgo.replace("{n}", String(diffDays));
}
