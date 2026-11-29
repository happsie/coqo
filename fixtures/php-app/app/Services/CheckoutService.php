<?php

declare(strict_types=1);

namespace App\Services;

use App\Contracts\PaymentGateway;

class CheckoutService
{
    public function __construct(private readonly PaymentGateway $gateway)
    {
    }

    /**
     * Charge a customer an amount plus tax, and return the receipt id.
     */
    public function checkout(string $customer, int $cents): string
    {
        return $this->gateway->charge($customer, $this->withTax($cents));
    }

    public function withTax(int $cents): int
    {
        return $cents + intdiv($cents, 5);
    }
}
