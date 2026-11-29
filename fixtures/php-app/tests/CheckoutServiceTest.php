<?php

declare(strict_types=1);

namespace Tests;

use App\Gateways\ArrayGateway;
use App\Services\CheckoutService;

final class CheckoutServiceTest
{
    public function testCheckoutAddsTax(): void
    {
        $gateway = new ArrayGateway();
        $service = new CheckoutService($gateway);
        $service->checkout('ada', 1000);

        assert($gateway->total() === 1200);
    }
}
