<?php

declare(strict_types=1);

namespace App\Contracts;

interface PaymentGateway
{
    /**
     * Charge an amount in cents and return the receipt id.
     */
    public function charge(string $customer, int $cents): string;

    public function refund(string $receipt): bool;
}
