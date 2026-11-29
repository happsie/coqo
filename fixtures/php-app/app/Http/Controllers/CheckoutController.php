<?php

declare(strict_types=1);

namespace App\Http\Controllers;

use App\Services\CheckoutService;

class CheckoutController
{
    public function __construct(private readonly CheckoutService $checkout)
    {
    }

    public function store(string $customer, int $cents): string
    {
        return $this->checkout->checkout($customer, $cents);
    }
}
