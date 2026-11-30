//! The README screenshots (`docs/screenshots/*.png`), rendered from a small
//! demo project, `acme-shop`:
//!
//! `cargo test -p phpide-ui readme_screenshots -- --ignored --nocapture`
//!
//! Needs PHP, Git and PHPantom (`scripts/fetch-phpantom.sh`). The test
//! runner and the debugger are driven by stand-ins, as in the Phase 6 gate:
//! a `vendor/bin/phpunit` that speaks TeamCity and a DBGp peer that answers
//! like Xdebug. The database scene uses the PostgreSQL of
//! `scripts/db-test-servers.sh` (`PHPIDE_TEST_POSTGRES_URL`) and is skipped
//! without it.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use egui_kittest::Harness;

use crate::design::{install, snapshot, Density, Theme, ThemeId};
use crate::toolwindows::ToolWindow;
use crate::PhpIdeApp;

const SIZE: egui::Vec2 = egui::vec2(1440.0, 900.0);

const COMPOSER: &str = r##"{
    "name": "acme/shop",
    "description": "Orders, catalog and payments of the Acme shop",
    "type": "project",
    "require": {
        "php": "^8.2"
    },
    "require-dev": {
        "phpunit/phpunit": "^11.4"
    },
    "autoload": {
        "psr-4": { "Acme\\Shop\\": "src/" }
    },
    "autoload-dev": {
        "psr-4": { "Acme\\Shop\\Tests\\": "tests/" }
    }
}
"##;

const GITIGNORE: &str = "/vendor/\n/.phpide/\n.phpunit.cache\n";

const PROJECT_README: &str = "# Acme Shop\n\nOrders, catalog and payments.\n\n```bash\ncomposer install\nvendor/bin/phpunit\n```\n";

const PHPUNIT_XML: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<phpunit bootstrap="vendor/autoload.php" colors="true">
    <testsuites>
        <testsuite name="unit">
            <directory>tests</directory>
        </testsuite>
    </testsuites>
    <source>
        <include>
            <directory>src</directory>
        </include>
    </source>
</phpunit>
"##;

const AUTOLOAD: &str = r##"<?php

spl_autoload_register(static function (string $class): void {
    foreach (['Acme\\Shop\\Tests\\' => '/../tests/', 'Acme\\Shop\\' => '/../src/'] as $prefix => $dir) {
        if (str_starts_with($class, $prefix)) {
            require __DIR__ . $dir . str_replace('\\', '/', substr($class, strlen($prefix))) . '.php';
            return;
        }
    }
});
"##;

const MONEY: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop;

/**
 * An amount of money in cents, in one currency.
 */
final class Money
{
    public function __construct(
        public readonly int $cents,
        public readonly string $currency = 'USD',
    ) {
    }

    public function add(Money $other): self
    {
        return new self($this->cents + $other->cents, $this->currency);
    }

    public function times(int $quantity): self
    {
        return new self($this->cents * $quantity, $this->currency);
    }

    public function format(): string
    {
        return sprintf('%s %.2f', $this->currency, $this->cents / 100);
    }
}
"##;

const PRODUCT: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Catalog;

use Acme\Shop\Money;

final class Product
{
    public function __construct(
        public readonly int $id,
        public readonly string $sku,
        public readonly string $name,
        public readonly Money $price,
    ) {
    }
}
"##;

const PRODUCTS: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Catalog;

interface ProductRepository
{
    public function get(int $id): Product;
}
"##;

const CHARGE: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Payment;

use Acme\Shop\Money;

final class Charge
{
    public function __construct(
        public readonly string $id,
        public readonly Money $amount,
    ) {
    }
}
"##;

const GATEWAY: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Payment;

use Acme\Shop\Money;

interface PaymentGateway
{
    /**
     * Charges a tokenized card.
     *
     * @throws PaymentDeclined
     */
    public function charge(string $cardToken, Money $amount): Charge;
}
"##;

const DECLINED: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Payment;

final class PaymentDeclined extends \RuntimeException
{
}
"##;

const STATUS: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Order;

enum OrderStatus: string
{
    case Pending = 'pending';
    case Paid = 'paid';
    case Shipped = 'shipped';
    case Cancelled = 'cancelled';

    public function isOpen(): bool
    {
        return $this === self::Pending || $this === self::Paid;
    }
}
"##;

const LINE: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Order;

use Acme\Shop\Catalog\Product;
use Acme\Shop\Money;

final class OrderLine
{
    public function __construct(
        public readonly Product $product,
        public int $quantity,
    ) {
    }

    public function subtotal(): Money
    {
        return $this->product->price->times($this->quantity);
    }
}
"##;

const ORDER: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Order;

use Acme\Shop\Catalog\Product;
use Acme\Shop\Money;
use DateTimeImmutable;
use DomainException;

final class Order
{
    /** @var array<string, OrderLine> */
    private array $lines = [];

    private OrderStatus $status = OrderStatus::Pending;

    private ?string $paymentId = null;

    public function __construct(
        public readonly int $id,
        public readonly int $customerId,
        public readonly DateTimeImmutable $placedAt = new DateTimeImmutable(),
    ) {
    }

    /**
     * Adds a product, merging it with the line of the same SKU.
     */
    public function add(Product $product, int $quantity = 1): void
    {
        $line = $this->lines[$product->sku] ??= new OrderLine($product, 0);
        $line->quantity += $quantity;
    }

    /**
     * The sum of every line.
     */
    public function total(): Money
    {
        $total = new Money(0);
        foreach ($this->lines as $line) {
            $total = $total->add($line->subtotal());
        }

        return $total;
    }

    /**
     * Records the payment of a pending order.
     *
     * @throws DomainException when the order is not pending
     */
    public function markPaid(string $paymentId): void
    {
        if ($this->status !== OrderStatus::Pending) {
            throw new DomainException("Order {$this->id} is {$this->status->value}.");
        }
        $this->status = OrderStatus::Paid;
        $this->paymentId = $paymentId;
    }

    /**
     * Cancels an open order. A paid order is refunded by the caller.
     */
    public function cancel(string $reason): void
    {
        if (!$this->status->isOpen()) {
            throw new DomainException("Order {$this->id} can no longer be cancelled.");
        }
        $this->status = OrderStatus::Cancelled;
    }

    public function status(): OrderStatus
    {
        return $this->status;
    }

    /** @return list<OrderLine> */
    public function lines(): array
    {
        return array_values($this->lines);
    }
}
"##;

const ORDERS: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Order;

interface OrderRepository
{
    public function nextId(): int;

    public function find(int $id): ?Order;

    public function save(Order $order): void;
}
"##;

const NOT_FOUND: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Order;

final class OrderNotFound extends \RuntimeException
{
    public function __construct(public readonly int $orderId)
    {
        parent::__construct("Order {$orderId} does not exist.");
    }
}
"##;

/// `OrderService.php` as committed: no `cancel()` yet.
const SERVICE_COMMITTED: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Order;

use Acme\Shop\Catalog\ProductRepository;
use Acme\Shop\Payment\PaymentGateway;
use InvalidArgumentException;

/**
 * Places and pays orders.
 */
final class OrderService
{
    private const MAX_LINES = 50;

    public function __construct(
        private readonly OrderRepository $orders,
        private readonly ProductRepository $products,
        private readonly PaymentGateway $payments,
    ) {
    }

    /**
     * @param array<int, int> $items quantity by product id
     */
    public function place(int $customerId, array $items): Order
    {
        if (count($items) > self::MAX_LINES) {
            throw new InvalidArgumentException('Too many lines in one order.');
        }

        $order = new Order($this->orders->nextId(), $customerId);
        foreach ($items as $productId => $quantity) {
            $order->add($this->products->get($productId), $quantity);
        }
        $this->orders->save($order);

        return $order;
    }

    public function pay(Order $order, string $cardToken): void
    {
        $charge = $this->payments->charge($cardToken, $order->total());
        $order->markPaid($charge->id);
        $this->orders->save($order);
    }
}
"##;

/// `OrderService.php` with the work in progress.
const SERVICE: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Order;

use Acme\Shop\Catalog\ProductRepository;
use Acme\Shop\Payment\PaymentGateway;
use InvalidArgumentException;

/**
 * Places, pays and cancels orders.
 */
final class OrderService
{
    private const MAX_LINES = 50;

    public function __construct(
        private readonly OrderRepository $orders,
        private readonly ProductRepository $products,
        private readonly PaymentGateway $payments,
    ) {
    }

    /**
     * @param array<int, int> $items quantity by product id
     */
    public function place(int $customerId, array $items): Order
    {
        if ($items === [] || count($items) > self::MAX_LINES) {
            throw new InvalidArgumentException('An order has 1 to 50 lines.');
        }

        $order = new Order($this->orders->nextId(), $customerId);
        foreach ($items as $productId => $quantity) {
            $order->add($this->products->get($productId), $quantity);
        }
        $this->orders->save($order);

        return $order;
    }

    public function pay(Order $order, string $cardToken): void
    {
        $charge = $this->payments->charge($cardToken, $order->total());
        $order->markPaid($charge->id);
        $this->orders->save($order);
    }

    public function cancel(int $orderId, string $reason): void
    {
        $order = $this->orders->find($orderId)
            ?? throw new OrderNotFound($orderId);
        $order->cancel($reason);
        $this->orders->save($order);
    }
}
"##;

const SERVICE_TEST: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Tests\Order;

use Acme\Shop\Catalog\Product;
use Acme\Shop\Money;
use Acme\Shop\Order\OrderService;
use Acme\Shop\Order\OrderStatus;
use PHPUnit\Framework\TestCase;

final class OrderServiceTest extends TestCase
{
    private InMemoryShop $shop;

    private OrderService $service;

    protected function setUp(): void
    {
        $this->shop = new InMemoryShop([
            new Product(101, 'TSHIRT-M', 'T-shirt', new Money(1990)),
            new Product(205, 'MUG', 'Mug', new Money(1250)),
        ]);
        $this->service = new OrderService($this->shop, $this->shop, $this->shop);
    }

    public function testPlacesAnOrderWithOneLinePerSku(): void
    {
        $order = $this->service->place(42, [101 => 2, 205 => 1]);

        $this->assertCount(2, $order->lines());
        $this->assertSame(5230, $order->total()->cents);
    }

    public function testRejectsAnEmptyOrder(): void
    {
        $this->expectException(\InvalidArgumentException::class);
        $this->service->place(42, []);
    }

    public function testPaysAPendingOrder(): void
    {
        $order = $this->service->place(42, [205 => 1]);
        $this->service->pay($order, 'tok_visa');

        $this->assertSame(OrderStatus::Paid, $order->status());
    }

    public function testCannotPayTwice(): void
    {
        $order = $this->service->place(42, [205 => 1]);
        $this->service->pay($order, 'tok_visa');

        $this->expectException(\DomainException::class);
        $this->service->pay($order, 'tok_visa');
    }

    public function testCancelsAnOpenOrder(): void
    {
        $order = $this->service->place(42, [101 => 1]);
        $this->service->cancel($order->id, 'Changed my mind');

        $this->assertSame(OrderStatus::Cancelled, $order->status());
    }
}
"##;

const MONEY_TEST: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Tests;

use Acme\Shop\Money;
use PHPUnit\Framework\TestCase;

final class MoneyTest extends TestCase
{
    public function testFormatsCents(): void
    {
        $this->assertSame('USD 19.90', (new Money(1990))->format());
    }
}
"##;

const PLACE_ORDER: &str = r##"<?php

declare(strict_types=1);

use Acme\Shop\Order\OrderService;

require __DIR__ . '/../vendor/autoload.php';

/** @var OrderService $orders */
$orders = require __DIR__ . '/../config/services.php';

$order = $orders->place(customerId: 42, items: [101 => 2, 205 => 1, 318 => 3]);

printf("Order #%d placed: %s\n", $order->id, $order->total()->format());
"##;

/// A PHPUnit stand-in that reports `OrderServiceTest` in TeamCity format.
const FAKE_PHPUNIT: &str = r###"<?php
$filter = null;
for ($i = 1; $i < count($argv); $i++) {
    if ($argv[$i] === '--filter') { $filter = $argv[++$i]; }
}
$file = getcwd() . '/tests/Order/OrderServiceTest.php';
$source = file($file);
$class = 'Acme\Shop\Tests\Order\OrderServiceTest';
$tests = [
    'testPlacesAnOrderWithOneLinePerSku' => [14, null],
    'testRejectsAnEmptyOrder' => [3, null],
    'testPaysAPendingOrder' => [21, null],
    'testCannotPayTwice' => [9, 'Failed asserting that exception of type "DomainException" is thrown.'],
    'testCancelsAnOpenOrder' => [6, null],
];
function tc($s) { return str_replace(['|', "'", "\n", '[', ']'], ['||', "|'", '|n', '|[', '|]'], $s); }
function line_of($source, $needle) {
    foreach ($source as $i => $text) { if (str_contains($text, $needle)) { return $i + 1; } }
    return 1;
}
$selected = [];
foreach ($tests as $name => $test) {
    if ($filter === null || preg_match('{' . $filter . '}', $class . '::' . $name)) {
        $selected[$name] = $test;
    }
}
echo "PHPUnit 11.4.3 by Sebastian Bergmann and contributors.\n\n";
echo "##teamcity[testCount count='" . count($selected) . "' flowId='1']\n";
echo "##teamcity[testSuiteStarted name='" . tc($class) . "' locationHint='php_qn://" . tc($file) . "::\\" . tc($class) . "' flowId='1']\n";
$failed = 0;
foreach ($selected as $name => [$ms, $fail]) {
    echo "##teamcity[testStarted name='$name' locationHint='php_qn://" . tc($file) . "::\\" . tc($class) . "::$name' flowId='1']\n";
    if ($fail) {
        $failed++;
        $line = line_of($source, "function $name") + 6;
        echo "##teamcity[testFailed name='$name' message='" . tc($fail) . "' details='" . tc("$file:$line\n") . "' flowId='1']\n";
    }
    echo "##teamcity[testFinished name='$name' duration='$ms' flowId='1']\n";
}
echo "##teamcity[testSuiteFinished name='" . tc($class) . "' flowId='1']\n";
echo "\nTime: 00:00.058, Memory: 8.00 MB\n\n";
if ($failed) {
    echo "FAILURES!\nTests: " . count($selected) . ", Assertions: 9, Failures: $failed.\n";
    exit(1);
}
echo "OK (" . count($selected) . " tests, 9 assertions)\n";
"###;

const INDEX: &str = r##"<?php

declare(strict_types=1);

use Acme\Shop\Catalog\Product;
use Acme\Shop\Money;
use Acme\Shop\Order\Order;
use Acme\Shop\Order\OrderLine;

require __DIR__ . '/../vendor/autoload.php';

header('Content-Type: application/json');

$catalog = [
    101 => new Product(101, 'TSHIRT-M', 'T-shirt', new Money(1990)),
    205 => new Product(205, 'MUG', 'Mug', new Money(1250)),
    318 => new Product(318, 'STICKERS', 'Sticker pack', new Money(450)),
];

if ($_SERVER['REQUEST_METHOD'] === 'POST' && $_SERVER['REQUEST_URI'] === '/orders') {
    $input = json_decode(file_get_contents('php://input'), true, flags: JSON_THROW_ON_ERROR);
    $order = new Order(1024, $input['customerId']);
    foreach ($input['items'] as $productId => $quantity) {
        $order->add($catalog[$productId], $quantity);
    }

    http_response_code(201);
    echo json_encode([
        'id' => $order->id,
        'status' => $order->status()->value,
        'lines' => array_map(static fn (OrderLine $line) => [
            'sku' => $line->product->sku,
            'quantity' => $line->quantity,
            'subtotal' => $line->subtotal()->format(),
        ], $order->lines()),
        'total' => $order->total()->format(),
    ], JSON_PRETTY_PRINT);

    return;
}

http_response_code(404);
echo json_encode(['error' => 'Not found']);
"##;

const INSTALLED_JSON: &str = r##"{
    "packages": [
        {
            "name": "phpunit/phpunit",
            "version": "11.4.3",
            "type": "library",
            "autoload": { "classmap": ["src/"] },
            "install-path": "../phpunit/phpunit"
        }
    ],
    "dev": true
}
"##;

const AUTOLOAD_CLASSMAP: &str = r##"<?php

$vendorDir = dirname(__DIR__);
$baseDir = dirname($vendorDir);

return array(
    'PHPUnit\\Framework\\Assert' => $vendorDir . '/phpunit/phpunit/src/Framework/Assert.php',
    'PHPUnit\\Framework\\TestCase' => $vendorDir . '/phpunit/phpunit/src/Framework/TestCase.php',
);
"##;

const IN_MEMORY_SHOP: &str = r##"<?php

declare(strict_types=1);

namespace Acme\Shop\Tests\Order;

use Acme\Shop\Catalog\Product;
use Acme\Shop\Catalog\ProductRepository;
use Acme\Shop\Money;
use Acme\Shop\Order\Order;
use Acme\Shop\Order\OrderRepository;
use Acme\Shop\Payment\Charge;
use Acme\Shop\Payment\PaymentGateway;

/**
 * Orders, products and payments in memory, for the tests.
 */
final class InMemoryShop implements OrderRepository, ProductRepository, PaymentGateway
{
    /** @var array<int, Product> */
    private array $products = [];

    /** @var array<int, Order> */
    private array $orders = [];

    /** @param list<Product> $products */
    public function __construct(array $products)
    {
        foreach ($products as $product) {
            $this->products[$product->id] = $product;
        }
    }

    public function get(int $id): Product
    {
        return $this->products[$id];
    }

    public function nextId(): int
    {
        return count($this->orders) + 1;
    }

    public function find(int $id): ?Order
    {
        return $this->orders[$id] ?? null;
    }

    public function save(Order $order): void
    {
        $this->orders[$order->id] = $order;
    }

    public function charge(string $cardToken, Money $amount): Charge
    {
        return new Charge('ch_' . substr(md5($cardToken), 0, 12), $amount);
    }
}
"##;

/// The bits of PHPUnit the tests use, so PHPantom knows them.
const TEST_CASE: &str = r##"<?php

namespace PHPUnit\Framework;

abstract class TestCase extends Assert
{
    protected function setUp(): void
    {
    }

    /**
     * @param class-string<\Throwable> $exception
     */
    final public function expectException(string $exception): void
    {
    }
}
"##;

const ASSERT: &str = r##"<?php

namespace PHPUnit\Framework;

abstract class Assert
{
    /**
     * Asserts that two variables have the same type and value.
     */
    final public static function assertSame(mixed $expected, mixed $actual, string $message = ''): void
    {
    }

    /**
     * Asserts the number of elements of an array, Countable or Traversable.
     */
    final public static function assertCount(int $expectedCount, \Countable|iterable $haystack, string $message = ''): void
    {
    }
}
"##;

const AUTOLOAD_PSR4: &str = r##"<?php

$vendorDir = dirname(__DIR__);
$baseDir = dirname($vendorDir);

return array(
    'PHPUnit\\Framework\\' => array($vendorDir . '/phpunit/phpunit/src/Framework'),
    'Acme\\Shop\\Tests\\' => array($baseDir . '/tests'),
    'Acme\\Shop\\' => array($baseDir . '/src'),
);
"##;

/// The demo project, at a fixed path so the screenshots show the same
/// paths every time: committed, with `cancel()` as work in progress.
struct Shop {
    root: PathBuf,
}

impl Drop for Shop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
        let _ = std::fs::remove_dir(self.root.parent().unwrap());
    }
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn shop() -> Shop {
    let root = std::env::temp_dir().join("phpide-demo/acme-shop");
    let _ = std::fs::remove_dir_all(&root);
    for (path, text) in [
        ("composer.json", COMPOSER),
        (".gitignore", GITIGNORE),
        ("README.md", PROJECT_README),
        ("phpunit.xml", PHPUNIT_XML),
        ("public/index.php", INDEX),
        ("bin/place-order.php", PLACE_ORDER),
        ("src/Money.php", MONEY),
        ("src/Catalog/Product.php", PRODUCT),
        ("src/Catalog/ProductRepository.php", PRODUCTS),
        ("src/Payment/Charge.php", CHARGE),
        ("src/Payment/PaymentGateway.php", GATEWAY),
        ("src/Payment/PaymentDeclined.php", DECLINED),
        ("src/Order/Order.php", ORDER),
        ("src/Order/OrderLine.php", LINE),
        ("src/Order/OrderStatus.php", STATUS),
        ("src/Order/OrderRepository.php", ORDERS),
        ("src/Order/OrderService.php", SERVICE_COMMITTED),
        ("tests/MoneyTest.php", MONEY_TEST),
        ("tests/Order/OrderServiceTest.php", SERVICE_TEST),
        ("tests/Order/InMemoryShop.php", IN_MEMORY_SHOP),
        ("vendor/autoload.php", AUTOLOAD),
        ("vendor/bin/phpunit", FAKE_PHPUNIT),
        ("vendor/composer/autoload_psr4.php", AUTOLOAD_PSR4),
        ("vendor/composer/autoload_classmap.php", AUTOLOAD_CLASSMAP),
        ("vendor/composer/installed.json", INSTALLED_JSON),
        ("vendor/phpunit/phpunit/src/Framework/Assert.php", ASSERT),
        (
            "vendor/phpunit/phpunit/src/Framework/TestCase.php",
            TEST_CASE,
        ),
    ] {
        write(&root, path, text);
    }
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Ana Souza"]);
    git(&root, &["config", "user.email", "ana@acme.test"]);
    git(&root, &["config", "commit.gpgsign", "false"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "Place and pay orders"]);
    // Work in progress: cancelling orders.
    write(&root, "src/Order/OrderService.php", SERVICE);
    write(&root, "src/Order/OrderNotFound.php", NOT_FOUND);
    Shop { root }
}

fn open(root: &Path, files: Vec<PathBuf>) -> Harness<'static, PhpIdeApp> {
    let root = root.to_path_buf();
    let mut h = Harness::builder()
        .with_size(SIZE)
        .with_step_dt(1.0 / 60.0)
        .build_eframe(move |cc| {
            install(&cc.egui_ctx, Theme::default());
            let mut app = PhpIdeApp::new(root, false, files);
            if let Some(lsp) = app.lsp.take() {
                lsp.stop();
            }
            app.lsp_init = None;
            app
        });
    h.run_steps(3);
    h
}

/// Starts PHPantom the way the app does; false (and a note) without it.
fn phpantom(h: &mut Harness<'static, PhpIdeApp>) -> bool {
    {
        let app = h.state_mut();
        app.settings.lsp_engine = "phpantom".into();
        app.restart_lsp();
        if app.lsp_name != "PHPantom" {
            eprintln!("README SKIP: PHPantom: {:?}", app.lsp_start_error);
            return false;
        }
    }
    wait(h, "PHPantom running", |app| {
        app.lsp
            .as_ref()
            .is_some_and(|l| matches!(l.status(), phpide_lsp::LspStatus::Running(_)))
    });
    true
}

fn wait(h: &mut Harness<'static, PhpIdeApp>, what: &str, done: impl Fn(&PhpIdeApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done(h.state()) {
        h.step();
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Steps for `ms` of wall time, for answers nothing else waits on.
fn idle(h: &mut Harness<'static, PhpIdeApp>, ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn git_ready(app: &PhpIdeApp) -> bool {
    !app.vcs.busy() && app.vcs.snapshot().is_some()
}

/// Puts the caret on `needle` (plus `offset` chars) in the active file.
fn caret_at(h: &mut Harness<'static, PhpIdeApp>, needle: &str, offset: usize) {
    let text = h.state().ws.active_buffer().unwrap().document.text();
    let byte = text.find(needle).unwrap_or_else(|| panic!("{needle:?}"));
    let pos = text[..byte].chars().count() + offset;
    let app = h.state_mut();
    app.editors.set_caret(&mut app.ws, pos);
    app.cursor_char = pos;
    app.editors.request_focus();
    h.run_steps(2);
}

/// The height of an editor line at the default font size and density.
const EDITOR_LINE: f32 = 22.0;

/// Scrolls the active editor so that `line` (1-based) is the first shown.
fn scroll_to_line(h: &mut Harness<'static, PhpIdeApp>, line: usize) {
    let app = h.state_mut();
    let index = app.ws.active;
    let (view, _) = app
        .editors
        .pane_parts(crate::editor_area::Pane::Primary, &app.ws.buffers[index]);
    view.scroll.y = (line - 1) as f32 * EDITOR_LINE;
    h.run_steps(2);
}

/// Sets the size of a docked tool window, as a drag of its edge would.
fn panel_size(h: &Harness<'static, PhpIdeApp>, tw: ToolWindow, size: f32) {
    let id = egui::Id::new(format!("tool-window-{}", tw.title()));
    let outer_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size, size));
    h.ctx
        .data_mut(|d| d.insert_persisted(id, egui::containers::panel::PanelState { outer_rect }));
}

fn out_dir() -> PathBuf {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/screenshots");
    std::fs::create_dir_all(&out).unwrap();
    out
}

/// The software rasterizer leaves pixels uncovered where two triangles
/// meet: on the lines between panels they show as black dots and dashes
/// that the app (on the GPU) does not have. Neither the dark nor the light
/// theme paints pure black, so every black pixel takes the color of its
/// neighbour along the line it is on. (Black is the background of the
/// high-contrast theme: it is left alone.)
fn heal_seams(image: &mut snapshot::Image, theme: ThemeId) {
    const BLACK: [u8; 3] = [0, 0, 0];
    if matches!(theme, ThemeId::HighContrast) {
        return;
    }
    let (w, h) = (image.width, image.height);
    for _ in 0..16 {
        let source = image.rgba.clone();
        let at = |x: usize, y: usize| -> [u8; 3] {
            let i = (y * w + x) * 4;
            [source[i], source[i + 1], source[i + 2]]
        };
        let mut changed = false;
        for y in 0..h {
            for x in 0..w {
                if at(x, y) != BLACK {
                    continue;
                }
                let left = (x > 0).then(|| at(x - 1, y));
                let right = (x + 1 < w).then(|| at(x + 1, y));
                let up = (y > 0).then(|| at(x, y - 1));
                let down = (y + 1 < h).then(|| at(x, y + 1));
                let lit = |c: Option<[u8; 3]>| c.filter(|c| *c != BLACK);
                let vertical = up == Some(BLACK) || down == Some(BLACK);
                let pick = if vertical {
                    lit(up).or(lit(down)).or(lit(left)).or(lit(right))
                } else {
                    lit(left).or(lit(right)).or(lit(up)).or(lit(down))
                };
                if let Some(color) = pick {
                    let i = (y * w + x) * 4;
                    image.rgba[i..i + 3].copy_from_slice(&color);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
}

fn shoot(h: &mut Harness<'static, PhpIdeApp>, name: &str, theme: ThemeId) {
    let ctx = h.ctx.clone();
    install(&ctx, Theme::new(theme, Density::Comfortable));
    h.state_mut().editors.clear_layouts();
    let mut image = snapshot::render(&ctx, SIZE, 12, |ui| h.state_mut().frame_ui(ui));
    heal_seams(&mut image, theme);
    image.write_png(&out_dir().join(format!("{name}.png")));
    install(&ctx, Theme::default());
    h.state_mut().editors.clear_layouts();
    h.run_steps(2);
    eprintln!("README: docs/screenshots/{name}.png");
}

fn have(tool: &str) -> bool {
    std::process::Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// The editor in the three themes, then completion with documentation.
fn editor_scenes(root: &Path) {
    let service = root.join("src/Order/OrderService.php");
    let mut h = open(
        root,
        vec![
            root.join("src/Order/Order.php"),
            root.join("src/Money.php"),
            service.clone(),
        ],
    );
    if !phpantom(&mut h) {
        return;
    }
    {
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.open_file_tab(&service, false);
        app.tw.set_visible(ToolWindow::Project, true);
        app.tw.set_visible(ToolWindow::Structure, true);
        app.files.reveal(&app.jobs, &ctx, &service);
    }
    wait(&mut h, "Git", git_ready);
    // Indexing, semantic tokens and code lenses.
    idle(&mut h, 4000);
    caret_at(&mut h, "$order = new Order(", 4);
    scroll_to_line(&mut h, 4);
    idle(&mut h, 500);
    shoot(&mut h, "editor-dark", ThemeId::Dark);
    shoot(&mut h, "editor-light", ThemeId::Light);
    shoot(&mut h, "editor-high-contrast", ThemeId::HighContrast);

    // Ctrl+Space after `$order->` in pay(): the members of Order, with
    // the documentation of the one selected.
    h.state_mut().tw.set_visible(ToolWindow::Structure, false);
    caret_at(&mut h, "$order->total()", 8);
    scroll_to_line(&mut h, 25);
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Space);
    h.run_steps(2);
    wait(&mut h, "completion", |app| {
        app.completion
            .visible()
            .iter()
            .any(|i| i.label == "total" || i.label.starts_with("total("))
    });
    let index = h
        .state()
        .completion
        .visible()
        .iter()
        .position(|i| i.label == "total" || i.label.starts_with("total("))
        .unwrap();
    h.state_mut().completion.selected = index;
    wait(&mut h, "the documentation of total()", |app| {
        app.completion
            .selected_item()
            .is_some_and(|i| i.documentation.is_some())
    });
    idle(&mut h, 1500);
    shoot(&mut h, "completion", ThemeId::Dark);
    discard_edits(&mut h);
}

/// Undoes the typing, so the next scene opens the file as it is on disk.
fn discard_edits(h: &mut Harness<'static, PhpIdeApp>) {
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    for _ in 0..40 {
        if !h.state().ws.active_buffer().unwrap().dirty {
            break;
        }
        h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::Z);
        h.run_steps(1);
    }
    h.state_mut().discard_recovery();
    h.run_steps(2);
}

/// PHPUnit at the caret's class: the test tree with one failure.
fn test_scene(root: &Path) {
    let test = root.join("tests/Order/OrderServiceTest.php");
    let mut h = open(root, vec![test]);
    phpantom(&mut h);
    wait(&mut h, "Git", git_ready);
    panel_size(&h, ToolWindow::Run, 380.0);
    caret_at(&mut h, "final class", 8);
    h.key_press_modifiers(
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
        egui::Key::F10,
    );
    wait(&mut h, "the end of the run", |app| {
        let Some(id) = app.rd.selected else {
            return false;
        };
        app.rd
            .test_trees
            .get(&id)
            .is_some_and(|t| t.stats().total == 5)
            && app
                .rd
                .manager
                .session(id)
                .is_some_and(|s| !s.state.is_live())
    });
    caret_at(&mut h, "public function testCannotPayTwice", 16);
    scroll_to_line(&mut h, 41);
    idle(&mut h, 1500);
    shoot(&mut h, "tests", ThemeId::Dark);
}

/// A DBGp peer that pauses in `OrderService::place()` on `line`.
fn dbgp_peer(port: u16, root: &Path, line: usize) -> std::thread::JoinHandle<()> {
    let service = format!(
        "file://{}",
        root.join("src/Order/OrderService.php").display()
    );
    let script = format!("file://{}", root.join("bin/place-order.php").display());
    std::thread::spawn(move || {
        let mut stream = loop {
            if let Ok(s) = TcpStream::connect(("127.0.0.1", port)) {
                break s;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let send = |stream: &mut TcpStream, xml: String| {
            let _ = stream.write_all(xml.as_bytes());
            let _ = stream.write_all(&[0]);
        };
        send(
            &mut stream,
            format!(
                r#"<init xmlns="urn:debugger_protocol_v1" fileuri="{script}" language="PHP" protocol_version="1.0" appid="1" idekey="phpide"></init>"#
            ),
        );
        let mut reader = stream.try_clone().unwrap();
        let mut runs = 0;
        loop {
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            loop {
                match reader.read(&mut byte) {
                    Ok(0) | Err(_) => return,
                    Ok(_) if byte[0] == 0 => break,
                    Ok(_) => buf.push(byte[0]),
                }
            }
            let command = String::from_utf8_lossy(&buf).into_owned();
            let words: Vec<&str> = command.split_whitespace().collect();
            let name = words.first().copied().unwrap_or("");
            let arg = |flag: &str| -> String {
                words
                    .iter()
                    .position(|w| *w == flag)
                    .and_then(|i| words.get(i + 1))
                    .map(|s| s.trim_matches('"').to_string())
                    .unwrap_or_default()
            };
            let tid = arg("-i");
            let xml = match name {
                "breakpoint_set" => format!(
                    r#"<response command="breakpoint_set" transaction_id="{tid}" id="1" success="1"></response>"#
                ),
                "run" | "step_over" | "step_into" | "step_out" => {
                    runs += 1;
                    if runs == 1 {
                        format!(
                            r#"<response xmlns:xdebug="urn:debugger_protocol_v1" command="{name}" transaction_id="{tid}" status="break" reason="ok"><xdebug:message filename="{service}" lineno="{line}"/></response>"#
                        )
                    } else {
                        format!(
                            r#"<response command="{name}" transaction_id="{tid}" status="stopping" reason="ok"></response>"#
                        )
                    }
                }
                "stack_get" => format!(
                    r#"<response command="stack_get" transaction_id="{tid}"><stack where="Acme\Shop\Order\OrderService->place" level="0" type="file" filename="{service}" lineno="{line}"/><stack where="{{main}}" level="1" type="file" filename="{script}" lineno="12"/></response>"#
                ),
                "context_get" => format!(
                    r#"<response command="context_get" transaction_id="{tid}"><property name="$this" fullname="$this" type="object" classname="Acme\Shop\Order\OrderService" numchildren="3" children="1"></property><property name="$customerId" fullname="$customerId" type="int"><![CDATA[42]]></property><property name="$items" fullname="$items" type="array" numchildren="3" children="1"></property><property name="$order" fullname="$order" type="object" classname="Acme\Shop\Order\Order" numchildren="6" children="1"></property><property name="$productId" fullname="$productId" type="int"><![CDATA[318]]></property><property name="$quantity" fullname="$quantity" type="int"><![CDATA[3]]></property></response>"#
                ),
                "property_get" if arg("-n") == "$order" => format!(
                    r#"<response command="property_get" transaction_id="{tid}"><property name="$order" fullname="$order" type="object" classname="Acme\Shop\Order\Order" numchildren="6" children="1"><property name="id" fullname="$order-&gt;id" facet="public readonly" type="int"><![CDATA[1024]]></property><property name="customerId" fullname="$order-&gt;customerId" facet="public readonly" type="int"><![CDATA[42]]></property><property name="placedAt" fullname="$order-&gt;placedAt" facet="public readonly" type="object" classname="DateTimeImmutable" numchildren="3" children="1"></property><property name="lines" fullname="$order-&gt;lines" facet="private" type="array" numchildren="3" children="1"></property><property name="status" fullname="$order-&gt;status" facet="private" type="object" classname="Acme\Shop\Order\OrderStatus" numchildren="2" children="1"></property><property name="paymentId" fullname="$order-&gt;paymentId" facet="private" type="null"></property></property></response>"#
                ),
                "property_get" => format!(
                    r#"<response command="property_get" transaction_id="{tid}"><property name="$customerId" fullname="$customerId" type="int"><![CDATA[42]]></property></response>"#
                ),
                "stop" | "detach" => {
                    send(
                        &mut stream,
                        format!(
                            r#"<response command="{name}" transaction_id="{tid}" status="stopped" reason="ok"></response>"#
                        ),
                    );
                    return;
                }
                _ => format!(
                    r#"<response command="{name}" transaction_id="{tid}" success="1"></response>"#
                ),
            };
            send(&mut stream, xml);
        }
    })
}

/// A debug session paused in `place()`, with `$order` expanded.
fn debug_scene(root: &Path) {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    std::env::set_var("PHPIDE_DBGP_PORT", port.to_string());
    let service = root.join("src/Order/OrderService.php");
    let mut h = open(root, vec![service]);
    phpantom(&mut h);
    wait(&mut h, "Git", git_ready);
    let needle = "        $this->orders->save($order);\n\n        return $order;";
    let line = SERVICE[..SERVICE.find(needle).unwrap()].lines().count() + 1;
    caret_at(&mut h, needle, 8);
    h.state_mut().rd.selected_config_id = None;
    h.key_press(egui::Key::F9);
    h.run_steps(1);
    let _peer = dbgp_peer(port, root, line);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F9);
    wait(&mut h, "the pause", |app| {
        app.rd.status == crate::run_debug::DebugStatus::Paused && !app.rd.variables.is_empty()
    });
    panel_size(&h, ToolWindow::Debug, 400.0);
    caret_at(&mut h, needle, 8);
    scroll_to_line(&mut h, 27);
    h.state_mut().rd.toggle_variable("$order");
    wait(&mut h, "the children of $order", |app| {
        app.rd.children.contains_key("$order")
    });
    idle(&mut h, 1500);
    shoot(&mut h, "debugger", ThemeId::Dark);
    h.key_press_modifiers(egui::Modifiers::CTRL, egui::Key::F2);
    idle(&mut h, 300);
}

/// The Commit tool window and the side-by-side diff of the work in progress.
fn git_scene(root: &Path) {
    let service = root.join("src/Order/OrderService.php");
    let mut h = open(root, vec![service]);
    phpantom(&mut h);
    wait(&mut h, "Git", |app| {
        git_ready(app) && app.vcs.snapshot().is_some_and(|s| s.changes.len() == 2)
    });
    {
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.tw.set_visible(ToolWindow::Project, false);
        app.tw.set_visible(ToolWindow::Commit, true);
        app.commit_ui.message = "Cancel orders by id".into();
        app.open_diff(
            &ctx,
            crate::services::vcs::DiffRequest {
                path: "src/Order/OrderService.php".into(),
                old_path: None,
                from: crate::services::vcs::Side::Index,
                to: crate::services::vcs::Side::WorkTree,
            },
            "OrderService.php".into(),
        );
    }
    wait(&mut h, "the diff", |app| {
        app.diffs.active_tab().is_some_and(|t| t.data.is_some())
    });
    idle(&mut h, 500);
    h.key_press(egui::Key::F7);
    idle(&mut h, 1000);
    shoot(&mut h, "git", ThemeId::Dark);
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// Clicks the last button named `label`.
fn button(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    use egui_kittest::kittest::{NodeT, Queryable};
    let node = h
        .get_all_by_label(label)
        .rfind(|node| node.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("no button {label}"));
    node.click();
    h.run_steps(3);
}

/// Clicks whatever is named `label` last (a tab, a section).
fn click(h: &mut Harness<'static, PhpIdeApp>, label: &str) {
    use egui_kittest::kittest::Queryable;
    h.get_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("nothing named {label}"))
        .click();
    h.run_steps(3);
}

/// The shop's own API on PHP's built-in server, called from a Bruno
/// collection in the HTTP Client.
fn http_scene(root: &Path) {
    use phpide_http::collection::{create_collection, Collection, Format};
    use phpide_http::model::{BodyMode, EnvVar, Environment, KeyValue, Request};
    use phpide_http::ops;

    let port = free_port();
    let mut server = std::process::Command::new("php")
        .arg("-S")
        .arg(format!("127.0.0.1:{port}"))
        .arg("public/index.php")
        .current_dir(root)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "php -S did not start");
        std::thread::sleep(Duration::from_millis(50));
    }

    let dir = root.join("http/acme-shop");
    let c = create_collection(&dir, "Acme Shop API", Format::Yaml).unwrap();
    let orders = ops::create_folder(&c, &dir, "Orders").unwrap();
    let c = Collection::load(&dir).unwrap();
    let mut request = Request::new("Place order", "post", "{{baseUrl}}/orders");
    request.body.mode = BodyMode::Json;
    request.body.json =
        "{\n  \"customerId\": 42,\n  \"items\": {\n    \"101\": 2,\n    \"205\": 1,\n    \"318\": 3\n  }\n}"
            .into();
    request
        .headers
        .push(KeyValue::new("Accept", "application/json"));
    let place = ops::create_request(&c, &orders, request).unwrap();
    for (name, method) in [("Get order", "get"), ("Cancel order", "delete")] {
        let c = Collection::load(&dir).unwrap();
        ops::create_request(
            &c,
            &orders,
            Request::new(name, method, "{{baseUrl}}/orders/{{orderId}}"),
        )
        .unwrap();
    }
    let c = Collection::load(&dir).unwrap();
    let env = ops::create_environment(&c, "Local").unwrap();
    let mut environment = Environment::default();
    environment
        .vars
        .push(EnvVar::new("baseUrl", format!("http://127.0.0.1:{port}")));
    environment.vars.push(EnvVar::new("orderId", "1024"));
    ops::save_environment(&c, &env, &environment).unwrap();

    let mut h = open(root, Vec::new());
    phpantom(&mut h);
    h.state_mut().tw.set_visible(ToolWindow::Project, false);
    h.state_mut().tw.set_visible(ToolWindow::HttpClient, true);
    wait(&mut h, "the collections", |app| app.http.scanned);
    h.state_mut()
        .http
        .environments
        .insert(dir.clone(), "Local".into());
    h.state_mut().http.select_revealed(&place);
    assert!(crate::http_client::open_request(h.state_mut(), &place));
    h.run_steps(3);
    click(&mut h, "Body");
    button(&mut h, "Send");
    wait(&mut h, "the response", |app| {
        app.http
            .tabs
            .active_tab()
            .is_some_and(|t| t.running.is_none() && t.outcome.is_some())
    });
    idle(&mut h, 1000);
    shoot(&mut h, "http-client", ThemeId::Dark);
    let _ = server.kill();
    let _ = server.wait();
}

/// The shop's tables in the PostgreSQL of `scripts/db-test-servers.sh`.
const SHOP_SQL: &[&str] = &[
    "DROP SCHEMA IF EXISTS shop CASCADE",
    "CREATE SCHEMA shop",
    "CREATE TABLE shop.customers (id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY, \
     email text NOT NULL UNIQUE, name varchar(80) NOT NULL, city varchar(60))",
    "CREATE TABLE shop.products (id integer PRIMARY KEY, sku varchar(20) NOT NULL UNIQUE, \
     name varchar(80) NOT NULL, price numeric(10,2) NOT NULL)",
    "CREATE TABLE shop.orders (id bigserial PRIMARY KEY, \
     customer_id integer NOT NULL REFERENCES shop.customers(id), \
     status varchar(12) NOT NULL DEFAULT 'pending', total numeric(10,2), \
     placed_at timestamptz NOT NULL DEFAULT now())",
    "INSERT INTO shop.customers (email, name, city) SELECT 'customer' || n || '@example.com', \
     (ARRAY['Ana Souza','Bruno Lima','Carla Dias','Diego Alves','Elisa Rocha','Fábio Nunes'])[1 + n % 6], \
     (ARRAY['São Paulo','Recife','Curitiba','Salvador','Belo Horizonte','Porto Alegre'])[1 + n % 6] \
     FROM generate_series(1, 60) n",
    "INSERT INTO shop.products VALUES (101, 'TSHIRT-M', 'T-shirt', 19.90), \
     (205, 'MUG', 'Mug', 12.50), (318, 'STICKERS', 'Sticker pack', 4.50)",
    "INSERT INTO shop.orders (customer_id, status, total, placed_at) \
     SELECT 1 + n % 60, (ARRAY['pending','paid','shipped','cancelled'])[1 + n % 4], \
     (n * 37 % 900) + 19.90, \
     timestamptz '2026-11-01 09:00:00+00' + (n || ' hours')::interval \
     FROM generate_series(1, 400) n",
];

const CONSOLE_SQL: &str = "\
-- Revenue of the orders still open, by city
SELECT c.city, count(*) AS orders, sum(o.total) AS revenue
FROM orders o
JOIN customers c ON c.id = o.customer_id
WHERE o.status IN ('pending', 'paid')
GROUP BY c.city
ORDER BY revenue DESC;

-- The latest orders of one customer
SELECT id, status, total, placed_at
FROM orders
WHERE customer_id = :customer
ORDER BY placed_at DESC
LIMIT 20;
";

/// A PostgreSQL console with a result, and the explorer beside it.
fn database_scene(root: &Path) {
    use crate::database::{Group, Node, PasswordChange};
    use phpide_db::datasource::{DataSource, SourceColor};
    use phpide_db::{DriverKind, QueryOptions};

    let Ok(url) = std::env::var("PHPIDE_TEST_POSTGRES_URL") else {
        eprintln!("README SKIP: PHPIDE_TEST_POSTGRES_URL missing; no database screenshot");
        return;
    };
    let mut session = phpide_db::drivers::remote::connect(&url).unwrap();
    for sql in SHOP_SQL {
        session
            .execute(sql, &QueryOptions::default())
            .unwrap_or_else(|error| panic!("{sql}: {error:?}"));
    }
    drop(session);

    let mut h = open(root, Vec::new());
    phpantom(&mut h);
    let (id, path) = {
        let app = h.state_mut();
        app.tw.set_visible(ToolWindow::Project, false);
        app.tw.set_visible(ToolWindow::Database, true);
        let driver = DriverKind::from_name(url.split("://").next().unwrap()).unwrap();
        let mut source = DataSource::new("shop@localhost", driver);
        let password = source.apply_url(&url, root).unwrap();
        source.color = Some(SourceColor::Blue);
        let id = source.id.clone();
        app.db
            .save_source(
                source,
                password.map_or(PasswordChange::Keep, PasswordChange::Set),
            )
            .unwrap();
        app.db.connect(&id);
        app.db.tree.expanded.insert(Node::Source(id.clone()));
        app.db.open_console(&id, Some("shop"));
        let path = app.db.take_open_requests().remove(0);
        std::fs::write(&path, CONSOLE_SQL).unwrap();
        app.open_file_tab(&path, false);
        (id, path)
    };
    wait(&mut h, "the explorer", |app| {
        app.db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.list.is_some() && c.loading.is_empty())
    });
    {
        let app = h.state_mut();
        app.db.load_schema(&id, "shop");
        app.db
            .tree
            .expanded
            .insert(Node::Schema(id.clone(), "shop".into()));
        app.db
            .tree
            .expanded
            .insert(Node::Group(id.clone(), "shop".into(), Group::Tables));
    }
    wait(&mut h, "the schema", |app| {
        app.db
            .catalogs
            .get(&id)
            .is_some_and(|c| c.loading.is_empty())
    });
    {
        let app = h.state_mut();
        let index = app
            .ws
            .buffers
            .iter()
            .position(|b| b.path.as_deref() == Some(path.as_path()))
            .unwrap();
        app.ws.active = index;
        let text = app.ws.buffers[index].document.rope().to_string();
        let char = text[..text.find("SELECT c.city").unwrap()].chars().count();
        app.editors.set_caret(&mut app.ws, char);
        app.execute_sql();
    }
    wait(&mut h, "the result", |app| {
        app.db
            .sql
            .files
            .get(&path)
            .is_some_and(|file| !file.is_running() && !file.log.is_empty())
    });
    idle(&mut h, 1500);
    shoot(&mut h, "database", ThemeId::Dark);
}

#[test]
#[ignore = "writes the README screenshots"]
fn readme_screenshots() {
    if !have("php") || !have("git") {
        eprintln!("README SKIP: PHP and Git are needed");
        return;
    }
    let shop = shop();
    editor_scenes(&shop.root);
    test_scene(&shop.root);
    debug_scene(&shop.root);
    git_scene(&shop.root);
    http_scene(&shop.root);
    database_scene(&shop.root);
}
