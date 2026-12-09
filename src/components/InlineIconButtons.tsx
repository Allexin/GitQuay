interface InlineCopyButtonProps {
  copied: boolean;
  label: string;
  copiedLabel: string;
  onClick: () => void;
  testId?: string;
}

export function InlineCopyButton({
  copied,
  label,
  copiedLabel,
  onClick,
  testId,
}: InlineCopyButtonProps) {
  return (
    <button
      type="button"
      data-testid={testId}
      data-copied={copied ? "true" : "false"}
      aria-label={label}
      title={copied ? copiedLabel : label}
      onClick={onClick}
      className={`inline-flex items-center justify-center h-5 w-5 rounded transition-colors cursor-pointer shrink-0 ${
        copied
          ? "text-[var(--gq-success)] bg-[var(--gq-success-soft)]"
          : "text-[var(--gq-text-subtle)] hover:text-[var(--gq-text)] hover:bg-[var(--gq-surface-subtle)]"
      }`}
    >
      {copied ? (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.8"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-3.5 w-3.5"
          aria-hidden="true"
        >
          <path d="M3.25 8.5 6.5 11.75 12.75 4.75" />
        </svg>
      ) : (
        <svg
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.35"
          strokeLinecap="round"
          strokeLinejoin="round"
          className="h-3.5 w-3.5"
          aria-hidden="true"
        >
          <rect x="5.5" y="5.5" width="7.5" height="8" rx="1.25" />
          <path d="M10.5 5.5V3.75A1.25 1.25 0 0 0 9.25 2.5h-5A1.25 1.25 0 0 0 3 3.75v6A1.25 1.25 0 0 0 4.25 11H5.5" />
        </svg>
      )}
    </button>
  );
}

interface InlineEditButtonProps {
  label: string;
  onClick: () => void;
  testId?: string;
}

export function InlineEditButton({ label, onClick, testId }: InlineEditButtonProps) {
  return (
    <button
      type="button"
      data-testid={testId}
      aria-label={label}
      title={label}
      onClick={onClick}
      className="inline-flex items-center justify-center h-5 w-5 rounded text-[var(--gq-text-subtle)] hover:text-[var(--gq-text)] hover:bg-[var(--gq-surface-subtle)] transition-colors cursor-pointer shrink-0"
    >
      <svg
        viewBox="0 0 16 16"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.35"
        strokeLinecap="round"
        strokeLinejoin="round"
        className="h-3.5 w-3.5"
        aria-hidden="true"
      >
        <path d="M11.15 2.65a1.5 1.5 0 0 1 2.12 2.12L6.1 11.95l-2.85.75.75-2.85 7.15-7.2Z" />
        <path d="m9.8 4 2.2 2.2" />
      </svg>
    </button>
  );
}
