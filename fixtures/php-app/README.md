# php-app

A small Laravel-style Composer project for the PHP language servers' real-server test
(`crates/lsp-client/tests/php.rs`).

- `App\Contracts\PaymentGateway` is an interface with two implementations in other
  namespaces (`App\Gateways\ArrayGateway`, `App\Gateways\LoggingGateway`).
- `App\Services\CheckoutService` calls the gateway; `App\Http\Controllers\CheckoutController`
  calls the service: a call chain two levels deep.
- `tests/CheckoutServiceTest.php` uses the service (references).

There is nothing to install: the project has no dependencies.
