import type { ActivityTypeInference } from "@/lib/types";

/**
 * Determine the sign of a raw amount cell WITHOUT parsing its magnitude.
 *
 * Kept separate from `parseNumericValue` (which intentionally returns the
 * absolute value — that abs() is load-bearing across import validation). Handles
 * leading `-`/unicode-minus, accounting-style `(123.45)` parentheses, and
 * leading currency symbols/whitespace. Returns 0 for empty/zero magnitudes.
 */
export function detectAmountSign(raw: string | undefined | null): -1 | 0 | 1 {
  if (!raw) return 0;
  const s = raw.trim();
  if (!s) return 0;

  // Accounting negative: wrapped in parentheses, e.g. "(1,234.56)"
  const isNegative = /^\(.*\)$/.test(s) || /^[^0-9]*[-−]/.test(s);

  // Any non-zero digit means a non-zero magnitude.
  const hasNonZeroDigit = /[1-9]/.test(s);
  if (!hasNonZeroDigit) return 0;

  return isNegative ? -1 : 1;
}

/**
 * Infer an activity type when the import has no type column (or it didn't map).
 * Resolution order: description keywords (first match wins) → amount sign.
 * Returns {} when nothing matches (caller falls back to existing validation).
 */
export function inferActivityType(input: {
  description?: string;
  amountSign: -1 | 0 | 1;
  rules?: ActivityTypeInference;
}): { activityType?: string; subtype?: string } {
  const { description, amountSign, rules } = input;
  if (!rules) return {};

  // 1. Description keyword rules (case-insensitive substring, first match wins).
  if (description && rules.fromDescription?.length) {
    const haystack = description.toLowerCase();
    for (const rule of rules.fromDescription) {
      const needle = rule.contains?.trim().toLowerCase();
      if (needle && haystack.includes(needle)) {
        return { activityType: rule.activityType, subtype: rule.subtype };
      }
    }
  }

  // 2. Sign-based fallback.
  if (rules.fromSign) {
    if (amountSign > 0 && rules.fromSign.positive) {
      return { activityType: rules.fromSign.positive };
    }
    if (amountSign < 0 && rules.fromSign.negative) {
      return { activityType: rules.fromSign.negative };
    }
    if (amountSign === 0 && rules.fromSign.zero) {
      return { activityType: rules.fromSign.zero };
    }
  }

  return {};
}
