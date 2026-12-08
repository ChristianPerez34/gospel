const numberFormatter = new Intl.NumberFormat();
const compactNumberFormatter = new Intl.NumberFormat(undefined, {
  notation: "compact",
  maximumFractionDigits: 1,
});
const pluralRules = new Intl.PluralRules("en-US");

/** Formats an integer count with locale-aware grouping separators. */
export function formatCount(value: number): string {
  if (!Number.isFinite(value)) return "0";
  return numberFormatter.format(value);
}

/** Formats large counts compactly (e.g. 1.3K, 1M) for tight UI slots. */
export function formatCompactCount(value: number): string {
  if (!Number.isFinite(value)) return "0";
  if (Math.abs(value) < 10_000) return numberFormatter.format(value);
  return compactNumberFormatter.format(value);
}

/** Formats a count with locale plural rules (e.g. "1 rule", "1,284 rules"). */
export function pluralizeCount(count: number, singular: string, plural = `${singular}s`): string {
  const safe = Number.isFinite(count) ? count : 0;
  const word = pluralRules.select(safe) === "one" ? singular : plural;
  return `${formatCount(safe)} ${word}`;
}

/** Collapses line breaks and repeated whitespace for single-line UI slots. */
export function normalizeSingleLineText(value: string): string {
  return value.replace(/\s+/g, " ").trim();
}

/** Middle-truncates a filesystem path while preserving its root prefix and trailing segments. */
export function middleTruncatePath(path: string, maxLength = 56): string {
  const chars = Array.from(path);
  if (chars.length <= maxLength || maxLength < 12) return path;
  const headCount = Math.max(6, Math.floor((maxLength - 1) * 0.35));
  const tailCount = Math.max(6, maxLength - 1 - headCount);
  return `${chars.slice(0, headCount).join("")}…${chars.slice(-tailCount).join("")}`;
}
