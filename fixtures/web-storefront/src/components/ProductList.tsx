import { formatCents, type Product } from "../lib/pricing";

interface ProductListProps {
  products: readonly Product[];
  onAdd: (product: Product) => void;
}

export function ProductList({ products, onAdd }: ProductListProps) {
  return (
    <section aria-label="Products">
      <h2>Products</h2>
      <ul>
        {products.map((product) => (
          <li key={product.sku}>
            <span>{product.name}</span> <span>{formatCents(product.price)}</span>{" "}
            <button type="button" onClick={() => onAdd(product)}>
              Add {product.name}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
