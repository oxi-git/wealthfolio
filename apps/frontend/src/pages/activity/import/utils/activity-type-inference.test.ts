import { describe, expect, it } from "vitest";
import { detectAmountSign, inferActivityType } from "./activity-type-inference";

describe("detectAmountSign", () => {
  it("detects positive, negative, and zero", () => {
    expect(detectAmountSign("2500")).toBe(1);
    expect(detectAmountSign("+2500")).toBe(1);
    expect(detectAmountSign("-45")).toBe(-1);
    expect(detectAmountSign("0")).toBe(0);
    expect(detectAmountSign("0.00")).toBe(0);
    expect(detectAmountSign("")).toBe(0);
    expect(detectAmountSign(undefined)).toBe(0);
  });

  it("handles accounting parentheses and currency symbols / separators", () => {
    expect(detectAmountSign("(120.00)")).toBe(-1);
    expect(detectAmountSign("$1,234.56")).toBe(1);
    expect(detectAmountSign("-€1.234,56")).toBe(-1);
    expect(detectAmountSign("−45")).toBe(-1); // unicode minus
  });
});

describe("inferActivityType", () => {
  const rules = {
    fromDescription: [
      { contains: "PAYROLL", activityType: "DEPOSIT" },
      { contains: "starbucks", activityType: "WITHDRAWAL", subtype: "COFFEE" },
    ],
    fromSign: { positive: "DEPOSIT", negative: "WITHDRAWAL" },
  };

  it("returns nothing without rules", () => {
    expect(inferActivityType({ amountSign: 1 })).toEqual({});
  });

  it("uses sign when no description rule matches", () => {
    expect(inferActivityType({ description: "random memo", amountSign: 1, rules })).toEqual({
      activityType: "DEPOSIT",
    });
    expect(inferActivityType({ description: "random memo", amountSign: -1, rules })).toEqual({
      activityType: "WITHDRAWAL",
    });
  });

  it("prefers a matching description keyword over the sign (case-insensitive), with subtype", () => {
    // positive sign would say DEPOSIT, but the keyword wins -> WITHDRAWAL
    expect(inferActivityType({ description: "POS STARBUCKS #123", amountSign: 1, rules })).toEqual({
      activityType: "WITHDRAWAL",
      subtype: "COFFEE",
    });
  });

  it("returns empty when neither description nor sign yields a type", () => {
    expect(
      inferActivityType({ description: "x", amountSign: 0, rules: { fromSign: { positive: "DEPOSIT" } } }),
    ).toEqual({});
  });
});
