<?php

declare(strict_types=1);

namespace App\Gateways;

use App\Contracts\PaymentGateway;

final class ArrayGateway implements PaymentGateway
{
    /** @var array<string, int> */
    private array $charges = [];

    public function charge(string $customer, int $cents): string
    {
        $receipt = sprintf('r-%d', count($this->charges) + 1);
        $this->charges[$receipt] = $cents;

        return $receipt;
    }

    public function refund(string $receipt): bool
    {
        return array_key_exists($receipt, $this->charges);
    }

    public function total(): int
    {
        return array_sum($this->charges);
    }
}
