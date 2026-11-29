<?php

declare(strict_types=1);

namespace App\Gateways;

use App\Contracts\PaymentGateway;

final class LoggingGateway implements PaymentGateway
{
    /** @var list<string> */
    public array $log = [];

    public function __construct(private readonly PaymentGateway $inner)
    {
    }

    public function charge(string $customer, int $cents): string
    {
        $this->log[] = "charge $customer $cents";

        return $this->inner->charge($customer, $cents);
    }

    public function refund(string $receipt): bool
    {
        $this->log[] = "refund $receipt";

        return $this->inner->refund($receipt);
    }
}
