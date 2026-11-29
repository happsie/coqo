import { formatCents, subtotal, volumeDiscount, type CartLine } from "../lib/pricing";
import { DiscountLine } from "./DiscountLine";

interface CartProps {
  lines: readonly CartLine[];
  onQuantityChange: (sku: string, quantity: number) => void;
  onCheckout: () => void;
  busy?: boolean;
}

export function Cart({ lines, onQuantityChange, onCheckout, busy = false }: CartProps) {
  if (lines.length === 0) {
    return (
      <section aria-label="Cart">
        <h2>Cart</h2>
        <p>Your cart is empty.</p>
      </section>
    );
  }

  const sub = subtotal(lines);
  const discount = volumeDiscount(lines);

  return (
    <section aria-label="Cart">
      <h2>Cart</h2>
      <ul>
        {lines.map((line) => (
          <li key={line.product.sku}>
            <label>
              {line.product.name}
              <input
                type="number"
                min={0}
                value={line.quantity}
                onChange={(event) => onQuantityChange(line.product.sku, Number(event.target.value))}
              />
            </label>
            <span>{formatCents(line.product.price * line.quantity)}</span>
          </li>
        ))}
      </ul>
      <p>
        Subtotal <strong>{formatCents(sub)}</strong>
      </p>
      <DiscountLine discount={discount} />
      <p>
        Total <strong data-testid="cart-total">{formatCents(sub - discount)}</strong>
      </p>
      <button type="button" onClick={onCheckout} disabled={busy}>
        Check out
      </button>
    </section>
  );
}
