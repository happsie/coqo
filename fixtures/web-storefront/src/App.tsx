import { useState } from "react";
import { checkout, type PaymentResult } from "./api/checkout";
import { Cart } from "./components/Cart";
import { ProductList } from "./components/ProductList";
import { PRODUCTS } from "./lib/catalog";
import { addToCart, setQuantity, type CartLine } from "./lib/pricing";

interface AppProps {
  customerId?: string;
  fetchImpl?: typeof fetch;
}

export function App({ customerId = "c-1", fetchImpl }: AppProps) {
  const [lines, setLines] = useState<CartLine[]>([]);
  const [result, setResult] = useState<PaymentResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function handleCheckout() {
    setBusy(true);
    setError(null);
    try {
      const paid = await checkout(customerId, lines, fetchImpl);
      setResult(paid);
      if (paid.approved) {
        setLines([]);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <main>
      <h1>Storefront</h1>
      <ProductList products={PRODUCTS} onAdd={(product) => setLines(addToCart(lines, product))} />
      <Cart
        lines={lines}
        busy={busy}
        onQuantityChange={(sku, quantity) => setLines(setQuantity(lines, sku, quantity))}
        onCheckout={handleCheckout}
      />
      {result && (
        <p role="status">
          {result.approved
            ? `Paid $${result.amount.toFixed(2)}`
            : `Declined: ${result.reason ?? "unknown"}`}
        </p>
      )}
      {error && <p role="alert">{error}</p>}
    </main>
  );
}
