/** Prices are whole cents, so sums never drift. */
export type Cents = number;

export interface Product {
  sku: string;
  name: string;
  price: Cents;
}

export interface CartLine {
  product: Product;
  quantity: number;
}

export interface VolumeRule {
  /** How many items the cart needs for the discount. */
  threshold: number;
  /** The discount rate, in percent. */
  percent: number;
}

/** Mirrors the checkout-service default (`pricing.volume-*` in application.yml). */
export const DEFAULT_VOLUME_RULE: VolumeRule = { threshold: 10, percent: 5 };

export function itemCount(lines: readonly CartLine[]): number {
  return lines.reduce((count, line) => count + line.quantity, 0);
}

export function subtotal(lines: readonly CartLine[]): Cents {
  return lines.reduce((sum, line) => sum + line.product.price * line.quantity, 0);
}

/**
 * The volume discount the server will give, so the cart can show it before checkout.
 * One extra percent when a single line reaches the threshold, like VolumeDiscountRule.java.
 */
export function volumeDiscount(
  lines: readonly CartLine[],
  rule: VolumeRule = DEFAULT_VOLUME_RULE,
): Cents {
  if (itemCount(lines) < rule.threshold) {
    return 0;
  }
  const oneLineReaches = lines.some((line) => line.quantity >= rule.threshold);
  const rate = oneLineReaches ? rule.percent + 1 : rule.percent;
  return Math.round((subtotal(lines) * rate) / 100);
}

export function formatCents(amount: Cents): string {
  const sign = amount < 0 ? "-" : "";
  const abs = Math.abs(amount);
  return `${sign}$${Math.floor(abs / 100)}.${String(abs % 100).padStart(2, "0")}`;
}

/** Adds one of the product, or a new line for it. */
export function addToCart(lines: readonly CartLine[], product: Product): CartLine[] {
  const existing = lines.find((line) => line.product.sku === product.sku);
  if (!existing) {
    return [...lines, { product, quantity: 1 }];
  }
  return lines.map((line) => (line === existing ? { ...line, quantity: line.quantity + 1 } : line));
}

/** Sets a line's quantity; zero removes it. */
export function setQuantity(lines: readonly CartLine[], sku: string, quantity: number): CartLine[] {
  if (quantity <= 0) {
    return lines.filter((line) => line.product.sku !== sku);
  }
  return lines.map((line) => (line.product.sku === sku ? { ...line, quantity } : line));
}
