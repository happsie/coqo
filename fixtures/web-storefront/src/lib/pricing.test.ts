import {
  addToCart,
  formatCents,
  setQuantity,
  subtotal,
  volumeDiscount,
  type CartLine,
  type Product,
} from "./pricing";

const mug: Product = { sku: "mug", name: "Mug", price: 1000 };
const tee: Product = { sku: "tee", name: "T-shirt", price: 2500 };

describe("volumeDiscount", () => {
  it("is zero below the threshold", () => {
    expect(volumeDiscount([{ product: mug, quantity: 9 }])).toBe(0);
  });

  it("matches the server: one line reaching the threshold earns an extra percent", () => {
    // checkout-service's CheckoutControllerTest: 12 mugs at 10.00 is a 7.20 discount.
    expect(volumeDiscount([{ product: mug, quantity: 12 }])).toBe(720);
  });

  it("uses the base rate when the items are spread over lines", () => {
    const lines: CartLine[] = [
      { product: mug, quantity: 6 },
      { product: tee, quantity: 4 },
    ];
    expect(subtotal(lines)).toBe(16000);
    expect(volumeDiscount(lines)).toBe(800);
  });
});

describe("cart updates", () => {
  it("adds a product twice as one line", () => {
    const lines = addToCart(addToCart([], mug), mug);
    expect(lines).toEqual([{ product: mug, quantity: 2 }]);
  });

  it("removes a line at quantity zero", () => {
    expect(setQuantity([{ product: mug, quantity: 2 }], "mug", 0)).toEqual([]);
  });
});

describe("formatCents", () => {
  it("formats whole cents as dollars", () => {
    expect(formatCents(720)).toBe("$7.20");
    expect(formatCents(-5)).toBe("-$0.05");
  });
});
