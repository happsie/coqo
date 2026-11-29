<?php

namespace Shop\Checkout;

use Shop\Cart;
use Shop\Money;

/**
 * Takes the money.
 */
class CheckoutService
{
    const LIMIT = 10;

    private Cart $cart;

    public function __construct(Cart $cart)
    {
        $this->cart = $cart;
    }

    public function checkout(Money $total): bool
    {
        if ($total->isZero()) {
            return false;
        }
        return true;
    }
}

interface Payable
{
    public function pay(): void;
}

trait Loggable
{
    public function log(string $line): void
    {
        echo $line;
    }
}

enum Status
{
    case Open;
    case Closed;
}

function helper(int $x): int
{
    return $x * 2;
}
