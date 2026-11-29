import type { CartLine } from "../lib/pricing";

/** The checkout-service `PaymentResult`, as JSON. Amounts are decimal dollars there. */
export interface PaymentResult {
  orderId: string;
  amount: number;
  discount: number;
  approved: boolean;
  reason: string | null;
}

export class CheckoutError extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.name = "CheckoutError";
    this.status = status;
  }
}

/** `POST /checkout` on checkout-service. A declined payment (402) is a result, not an error. */
export async function checkout(
  customerId: string,
  lines: readonly CartLine[],
  fetchImpl: typeof fetch = fetch,
): Promise<PaymentResult> {
  const response = await fetchImpl("/checkout", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      customerId,
      lines: lines.map((line) => ({
        sku: line.product.sku,
        quantity: line.quantity,
        unitPrice: line.product.price / 100,
      })),
    }),
  });
  if (response.status !== 201 && response.status !== 402) {
    throw new CheckoutError(response.status, `checkout failed with HTTP ${response.status}`);
  }
  return (await response.json()) as PaymentResult;
}
