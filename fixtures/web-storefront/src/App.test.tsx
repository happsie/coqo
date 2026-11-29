import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { App } from "./App";

function jsonResponse(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

describe("App", () => {
  it("shows the discount line once the cart reaches the volume threshold", async () => {
    const user = userEvent.setup();
    render(<App />);

    expect(screen.getByText("Your cart is empty.")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Add Mug" }));
    expect(screen.queryByTestId("discount-line")).not.toBeInTheDocument();

    // The quantity is 1; typing a 2 after it makes 12.
    await user.type(screen.getByLabelText("Mug"), "2");

    expect(screen.getByTestId("discount-line")).toHaveTextContent("-$7.20");
    expect(screen.getByTestId("cart-total")).toHaveTextContent("$112.80");
  });

  it("posts the cart to /checkout and empties it when paid", async () => {
    const user = userEvent.setup();
    const fetchImpl = vi.fn<typeof fetch>(async () =>
      jsonResponse(201, {
        orderId: "o-1",
        amount: 25,
        discount: 0,
        approved: true,
        reason: null,
      }),
    );
    render(<App customerId="c-9" fetchImpl={fetchImpl} />);

    await user.click(screen.getByRole("button", { name: "Add T-shirt" }));
    await user.click(screen.getByRole("button", { name: "Check out" }));

    expect(await screen.findByRole("status")).toHaveTextContent("Paid $25.00");
    expect(screen.getByText("Your cart is empty.")).toBeInTheDocument();
    const [url, init] = fetchImpl.mock.calls[0]!;
    expect(url).toBe("/checkout");
    expect(JSON.parse(String(init?.body))).toEqual({
      customerId: "c-9",
      lines: [{ sku: "tee", quantity: 1, unitPrice: 25 }],
    });
  });

  it("keeps the cart when the payment is declined", async () => {
    const user = userEvent.setup();
    const fetchImpl = vi.fn<typeof fetch>(async () =>
      jsonResponse(402, {
        orderId: "o-2",
        amount: 25,
        discount: 0,
        approved: false,
        reason: "over the card limit",
      }),
    );
    render(<App fetchImpl={fetchImpl} />);

    await user.click(screen.getByRole("button", { name: "Add T-shirt" }));
    await user.click(screen.getByRole("button", { name: "Check out" }));

    expect(await screen.findByRole("status")).toHaveTextContent("Declined: over the card limit");
    expect(screen.getByLabelText("T-shirt")).toHaveValue(1);
  });
});
