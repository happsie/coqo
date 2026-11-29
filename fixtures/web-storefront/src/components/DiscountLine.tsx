import { formatCents, type Cents } from "../lib/pricing";

/** The cart's discount row; hidden when there is no discount. */
export function DiscountLine({ discount }: { discount: Cents }) {
  if (discount <= 0) {
    return null;
  }
  return (
    <p data-testid="discount-line">
      Volume discount <strong>{formatCents(-discount)}</strong>
    </p>
  );
}
