<?php

declare(strict_types=1);

require __DIR__ . '/vendor/autoload.php';

use Illuminate\Contracts\Console\Kernel as ConsoleKernel;
use Illuminate\Foundation\Application;
use Illuminate\Support\Facades\Facade;
use Illuminate\Support\Facades\Lang;
use Orchestra\Testbench\Concerns\CreatesApplication;
use Propaganistas\LaravelDisposableEmail\Contracts\Fetcher;
use Propaganistas\LaravelDisposableEmail\DisposableDomains;
use Propaganistas\LaravelDisposableEmail\DisposableEmailServiceProvider;
use Propaganistas\LaravelDisposableEmail\Facades\DisposableDomains as DisposableFacade;
use Propaganistas\LaravelDisposableEmail\Fetcher\DefaultFetcher;
use Propaganistas\LaravelDisposableEmail\Validation\Indisposable;
use Symfony\Component\Console\Output\BufferedOutput;

date_default_timezone_set('UTC');

class ConformanceCustomFetcher implements Fetcher
{
    public function handle($url): array
    {
        return [(string) $url];
    }
}

class ConformanceInvalidFetcher
{
    public function handle($url): mixed
    {
        return $url;
    }
}

class Harness
{
    use CreatesApplication;

    protected function getPackageProviders($app): array
    {
        return [DisposableEmailServiceProvider::class];
    }

    public function bootFreshApp(string $storagePath, ?callable $configure = null): Application
    {
        Facade::clearResolvedInstances();
        $app = $this->createApplication();
        $app['config']->set('app.locale', 'en');
        $app['config']->set('app.fallback_locale', 'en');
        $app['config']->set('cache.default', 'array');
        $app['config']->set('cache.stores.secondary', ['driver' => 'array']);
        $app['config']->set('disposable-email.storage', $storagePath);
        if ($configure !== null) {
            $configure($app);
        }
        $app->register(DisposableEmailServiceProvider::class);
        $app->boot();
        Facade::setFacadeApplication($app);
        return $app;
    }
}

$casesDir = dirname(__DIR__) . '/cases';
$outDir = dirname(__DIR__) . '/fixtures';
@mkdir($outDir, 0o755, true);

$installed = json_decode((string) file_get_contents(__DIR__ . '/vendor/composer/installed.json'), true, flags: JSON_THROW_ON_ERROR);
$packages = [];
foreach ($installed['packages'] ?? $installed as $pkg) {
    $packages[$pkg['name']] = $pkg['version'];
}
ksort($packages);

$harness = new Harness();
$caseFiles = glob($casesDir . '/*.json') ?: [];
sort($caseFiles);

$totalCount = 0;
$manifestGroups = [];

foreach ($caseFiles as $file) {
    $spec = json_decode((string) file_get_contents($file), true, flags: JSON_THROW_ON_ERROR);
    $group = (string) $spec['group'];
    $results = [];

    foreach ($spec['cases'] as $case) {
        $tmpDir = sys_get_temp_dir() . '/disposable-conformance-' . bin2hex(random_bytes(8));
        mkdir($tmpDir, 0o755, true);
        $storagePath = $tmpDir . '/disposable_domains.json';
        try {
            $out = runCase($harness, $case, $casesDir, $tmpDir, $storagePath);
        } finally {
            removeDir($tmpDir);
        }
            // Every case boots an application that loads the whole bundled list.
            gc_collect_cycles();

        $results[] = [
            'id' => $case['id'],
            'ability' => $case['ability'],
            'input' => stripMeta($case),
            'expected' => $out,
        ];
    }

    $payload = [
        'format_version' => 1,
        'group' => $group,
        'cases' => $results,
    ];

    $encoded = json_encode($payload, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) . "\n";
    $filename = $group . '.json';
    file_put_contents($outDir . '/' . $filename, $encoded);

    $totalCount += count($results);
    $manifestGroups[] = [
        'group' => $group,
        'file' => $filename,
        'count' => count($results),
        'sha256' => hash('sha256', $encoded),
    ];
}

$manifest = [
    'format_version' => 1,
    'generator' => 'conformance/php/generate.php',
    'php' => PHP_VERSION,
    'packages' => $packages,
    'count' => $totalCount,
    'groups' => $manifestGroups,
];

file_put_contents(
    $outDir . '/manifest.json',
    json_encode($manifest, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) . "\n"
);

/** @param array<string, mixed> $case */
function stripMeta(array $case): array
{
    unset($case['id'], $case['ability']);
    return $case;
}

function removeDir(string $dir): void
{
    if (! is_dir($dir)) {
        return;
    }
    $items = scandir($dir) ?: [];
    foreach ($items as $item) {
        if ($item === '.' || $item === '..') {
            continue;
        }
        $path = $dir . '/' . $item;
        if (is_dir($path)) {
            removeDir($path);
        } else {
            @chmod($path, 0o644);
            @unlink($path);
        }
    }
    @chmod($dir, 0o755);
    @rmdir($dir);
}

function resolveCaseSource(mixed $source, string $casesDir): mixed
{
    if (is_string($source) && str_starts_with($source, 'sources/')) {
        return $casesDir . '/' . $source;
    }
    return $source;
}

function sanitizeOutput(string $text, string $casesDir, string $tmpDir): string
{
    $text = str_replace($tmpDir . '/disposable_domains.json', '<STORAGE>', $text);
    $text = str_replace($tmpDir, '<TMP>', $text);
    $text = str_replace($casesDir . '/', '<CASES>/', $text);
    return $text;
}

/** @param array<string, mixed> $case */
function runCase(Harness $harness, array $case, string $casesDir, string $tmpDir, string $storagePath): array
{
    return match ($case['op']) {
        'config_defaults' => runConfigDefaults($harness, $storagePath),
        'provider_binding' => runProviderBinding($harness, $storagePath),
        'facade_check' => runFacadeCheck($harness, $storagePath, (string) $case['email']),
        'accessor_storage_path' => runAccessorStoragePath($harness, $storagePath, (string) $case['new_path']),
        'accessor_cache_key' => runAccessorCacheKey($harness, $storagePath, (string) $case['new_key']),
        'accessor_whitelist' => runAccessorWhitelist($harness, $storagePath, $case['whitelist']),
        'accessor_include_subdomains' => runAccessorIncludeSubdomains($harness, $storagePath, (bool) $case['value']),
        'construct_null_cache' => runConstructNullCache($storagePath),
        'provider_publish_paths' => runProviderPublishPaths($harness, $storagePath),
        'composer_discovery' => runComposerDiscovery(),
        'provider_boot' => runProviderBoot($harness, $storagePath),
        'bundled_summary' => runBundledSummary($harness, $storagePath),
        'check_email' => runCheckEmail($harness, $storagePath, $case),
        'get_domains_filtered' => runGetDomainsFiltered($harness, $storagePath, $case),
        'check_mx' => runCheckMx($harness, $storagePath, $case),
        'mx_memoization' => runMxMemoization($harness, $storagePath),
        'storage_load_precedence' => runStorageLoadPrecedence($harness, $storagePath, $case),
        'storage_save_evicts_cache' => runStorageSaveEvictsCache($harness, $storagePath, $case),
        'storage_flush_existing' => runStorageFlushExisting($harness, $storagePath),
        'storage_flush_missing' => runStorageFlushMissing($harness, $storagePath),
        'cache_load_precedence' => runCacheLoadPrecedence($harness, $storagePath, $case),
        'cache_disabled' => runCacheDisabled($harness, $storagePath),
        'cache_save_and_flush' => runCacheSaveAndFlush($harness, $storagePath, $case),
        'cache_invalid_recovery' => runCacheInvalidRecovery($harness, $storagePath, $case),
        'cache_whitelist_bypass' => runCacheWhitelistBypass($harness, $storagePath, $case),
        'cache_named_store' => runCacheNamedStore($harness, $storagePath),
        'storage_corrupt_json' => runStorageCorruptJson($harness, $storagePath),
        'fetcher_default' => runFetcherDefault($casesDir, $tmpDir, $case),
        'command_update' => runCommandUpdate($harness, $casesDir, $tmpDir, $storagePath, $case),
        'validate' => runValidate($harness, $storagePath, $case),
        'rule_set_parameters' => runRuleSetParameters(),
        default => throw new InvalidArgumentException('Unknown op: ' . $case['op']),
    };
}

function runConfigDefaults(Harness $harness, string $storagePath): array
{
    $app = $harness->bootFreshApp($storagePath);
    $raw = require __DIR__ . '/vendor/propaganistas/laravel-disposable-email/config/disposable-email.php';
    $storageSuffix = str_replace($app->storagePath() . '/', '', (string) $raw['storage']);

    return [
        'sources' => $raw['sources'],
        'fetcher' => $raw['fetcher'],
        'storage_relative_to_storage_path' => $storageSuffix,
        'whitelist' => $raw['whitelist'],
        'include_subdomains' => $raw['include_subdomains'],
        'cache' => $raw['cache'],
    ];
}

function runProviderBinding(Harness $harness, string $storagePath): array
{
    $app = $harness->bootFreshApp($storagePath);
    $byAlias = $app->make('disposable_email.domains');
    $byClass = $app->make(DisposableDomains::class);

    return [
        'alias_class' => get_class($byAlias),
        'class_class' => get_class($byClass),
        'same_instance' => $byAlias === $byClass,
    ];
}

function runFacadeCheck(Harness $harness, string $storagePath, string $email): array
{
    $harness->bootFreshApp($storagePath);
    return [
        'is_disposable' => DisposableFacade::isDisposable($email),
        'is_not_disposable' => DisposableFacade::isNotDisposable($email),
        'is_indisposable' => DisposableFacade::isIndisposable($email),
    ];
}

function runAccessorStoragePath(Harness $harness, string $storagePath, string $newPath): array
{
    $app = $harness->bootFreshApp($storagePath);
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $initialMatchesConfig = $disposable->getStoragePath() === $storagePath;
    $disposable->setStoragePath($newPath);

    return [
        'initial_matches_config' => $initialMatchesConfig,
        'updated' => $disposable->getStoragePath(),
    ];
}

function runAccessorCacheKey(Harness $harness, string $storagePath, string $newKey): array
{
    $app = $harness->bootFreshApp($storagePath);
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $initial = $disposable->getCacheKey();
    $disposable->setCacheKey($newKey);

    return [
        'initial' => $initial,
        'updated' => $disposable->getCacheKey(),
    ];
}

function runAccessorWhitelist(Harness $harness, string $storagePath, array $whitelist): array
{
    $app = $harness->bootFreshApp($storagePath);
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $initial = $disposable->getWhitelist();
    $disposable->setWhitelist($whitelist);

    return [
        'initial' => $initial,
        'updated' => $disposable->getWhitelist(),
    ];
}

function runAccessorIncludeSubdomains(Harness $harness, string $storagePath, bool $value): array
{
    $app = $harness->bootFreshApp($storagePath);
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $initial = $disposable->getIncludeSubdomains();
    $disposable->setIncludeSubdomains($value);

    return [
        'initial' => $initial,
        'updated' => $disposable->getIncludeSubdomains(),
    ];
}

function runConstructNullCache(string $storagePath): array
{
    $instance = new DisposableDomains(null);
    $instance->setStoragePath($storagePath);
    $instance->bootstrap();

    return [
        'domains_count' => count($instance->getDomains()),
        'yopmail_disposable' => $instance->isDisposable('example@yopmail.com'),
    ];
}

function runProviderPublishPaths(Harness $harness, string $storagePath): array
{
    $harness->bootFreshApp($storagePath);
    $paths = DisposableEmailServiceProvider::pathsToPublish(
        DisposableEmailServiceProvider::class,
        'laravel-disposable-email'
    );
    $normalized = [];
    foreach ($paths as $from => $to) {
        $normalized[basename((string) $from)] = basename((string) $to);
    }
    return ['publishes' => $normalized];
}

function runComposerDiscovery(): array
{
    $composer = json_decode(
        (string) file_get_contents(__DIR__ . '/vendor/propaganistas/laravel-disposable-email/composer.json'),
        true,
        flags: JSON_THROW_ON_ERROR
    );
    return [
        'providers' => $composer['extra']['laravel']['providers'] ?? [],
    ];
}

function runProviderBoot(Harness $harness, string $storagePath): array
{
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.enabled', false);
    });

    try {
        $clean = $app['validator']->make(['email' => 'example@gmail.com'], ['email' => 'indisposable'])->passes();
        $disposable = $app['validator']->make(['email' => 'example@yopmail.com'], ['email' => 'indisposable'])->passes();
    } catch (\Throwable $e) {
        return ['string_rule_registered' => false, 'error_class' => get_class($e), 'command_registered' => false];
    }

    /** @var ConsoleKernel $kernel */
    $kernel = $app->make(ConsoleKernel::class);

    return [
        'string_rule_registered' => true,
        'clean_passes' => $clean,
        'disposable_passes' => $disposable,
        'command_registered' => isset($kernel->all()['disposable:update']),
        'command_description' => $kernel->all()['disposable:update']->getDescription(),
    ];
}

function runBundledSummary(Harness $harness, string $storagePath): array
{
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.enabled', false);
    });
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $domains = $disposable->getDomains();
    $bundledPath = __DIR__ . '/vendor/propaganistas/laravel-disposable-email/domains.json';

    return [
        'count' => count($domains),
        'sha256' => hash_file('sha256', $bundledPath),
        'contains_yopmail' => in_array('yopmail.com', $domains, true),
        'contains_mailinator' => in_array('mailinator.com', $domains, true),
        'contains_mail_mailinator' => in_array('mail.mailinator.com', $domains, true),
        'contains_punycode_yahoo' => in_array('account.xn--yaho-sqa.com', $domains, true),
        'contains_gmail' => in_array('gmail.com', $domains, true),
    ];
}

function runCheckEmail(Harness $harness, string $storagePath, array $case): array
{
    if (isset($case['storage_domains'])) {
        file_put_contents($storagePath, json_encode($case['storage_domains']));
    }
    $app = $harness->bootFreshApp($storagePath, function (Application $app) use ($case): void {
        $app['config']->set('disposable-email.cache.enabled', false);
        if (array_key_exists('include_subdomains', $case)) {
            $app['config']->set('disposable-email.include_subdomains', (bool) $case['include_subdomains']);
        }
        if (array_key_exists('whitelist', $case)) {
            $app['config']->set('disposable-email.whitelist', $case['whitelist']);
        }
    });
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $email = (string) $case['email'];

    return [
        'is_disposable' => $disposable->isDisposable($email),
        'is_not_disposable' => $disposable->isNotDisposable($email),
        'is_indisposable' => $disposable->isIndisposable($email),
    ];
}

function runGetDomainsFiltered(Harness $harness, string $storagePath, array $case): array
{
    file_put_contents($storagePath, json_encode($case['storage_domains']));
    $app = $harness->bootFreshApp($storagePath, function (Application $app) use ($case): void {
        $app['config']->set('disposable-email.cache.enabled', false);
        $app['config']->set('disposable-email.whitelist', $case['whitelist']);
    });
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);

    return [
        'domains' => array_values($disposable->getDomains()),
    ];
}

function runCheckMx(Harness $harness, string $storagePath, array $case): array
{
    $app = $harness->bootFreshApp($storagePath, function (Application $app) use ($case): void {
        $app['config']->set('disposable-email.cache.enabled', false);
        if (array_key_exists('include_subdomains', $case)) {
            $app['config']->set('disposable-email.include_subdomains', (bool) $case['include_subdomains']);
        }
        if (array_key_exists('whitelist', $case)) {
            $app['config']->set('disposable-email.whitelist', $case['whitelist']);
        }
    });
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $records = $case['mx_records'] ?? [];
    $disposable->setMxResolver(fn (string $domain): array => $records[$domain] ?? []);
    $email = (string) $case['email'];

    return [
        'is_disposable_without_mx' => $disposable->isDisposable($email, false),
        'is_disposable_with_mx' => $disposable->isDisposable($email, true),
        'is_not_disposable_with_mx' => $disposable->isNotDisposable($email, true),
        'is_indisposable_with_mx' => $disposable->isIndisposable($email, true),
    ];
}

function runMxMemoization(Harness $harness, string $storagePath): array
{
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.enabled', false);
    });
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);

    $callsFirst = 0;
    $disposable->setMxResolver(function (string $domain) use (&$callsFirst): array {
        $callsFirst++;
        return [['type' => 'MX', 'target' => 'mx.yopmail.com', 'pri' => 10]];
    });

    $first = $disposable->isDisposable('a@memo.example', true);
    $second = $disposable->isDisposable('b@memo.example', true);

    $callsSecond = 0;
    $disposable->setMxResolver(function (string $domain) use (&$callsSecond): array {
        $callsSecond++;
        return [['type' => 'MX', 'target' => 'mx.clean.example', 'pri' => 10]];
    });

    $afterReset = $disposable->isDisposable('a@memo.example', true);

    return [
        'first' => $first,
        'second' => $second,
        'calls_before_reset' => $callsFirst,
        'after_reset' => $afterReset,
        'calls_after_reset' => $callsSecond,
    ];
}

function runStorageLoadPrecedence(Harness $harness, string $storagePath, array $case): array
{
    file_put_contents($storagePath, json_encode($case['storage_domains']));
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.enabled', false);
    });
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);

    return [
        'domains' => array_values($disposable->getDomains()),
        'custom_disposable' => $disposable->isDisposable('a@custom-storage.example'),
        'bundled_yopmail_disposable' => $disposable->isDisposable('a@yopmail.com'),
    ];
}

function runStorageSaveEvictsCache(Harness $harness, string $storagePath, array $case): array
{
    $app = $harness->bootFreshApp($storagePath);
    $key = (string) $app['config']['disposable-email.cache.key'];
    $app['cache']->store()->forever($key, $case['initial_cache']);

    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $beforeSaveDomains = array_values($disposable->getDomains());

    $saved = $disposable->saveToStorage($case['save_domains']);
    $cacheAfterSave = $app['cache']->store()->get($key);
    $inMemoryBeforeBootstrap = array_values($disposable->getDomains());
    $disposable->bootstrap();
    $inMemoryAfterBootstrap = array_values($disposable->getDomains());

    return [
        'before_save_domains' => $beforeSaveDomains,
        'save_succeeded' => $saved !== false,
        'file_contents' => json_decode((string) file_get_contents($storagePath), true),
        'cache_after_save' => $cacheAfterSave,
        'in_memory_before_bootstrap' => $inMemoryBeforeBootstrap,
        'in_memory_after_bootstrap' => $inMemoryAfterBootstrap,
    ];
}

function runStorageFlushExisting(Harness $harness, string $storagePath): array
{
    file_put_contents($storagePath, json_encode(['temp.example']));
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.enabled', false);
    });
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $existedBefore = is_file($storagePath);
    $disposable->flushStorage();
    $existsAfter = is_file($storagePath);
    $inMemoryStillOld = array_values($disposable->getDomains());

    return [
        'existed_before' => $existedBefore,
        'exists_after' => $existsAfter,
        'in_memory_after_flush' => $inMemoryStillOld,
    ];
}

function runStorageFlushMissing(Harness $harness, string $storagePath): array
{
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.enabled', false);
    });
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $disposable->flushStorage();

    return [
        'exists_after' => is_file($storagePath),
    ];
}

function runCacheLoadPrecedence(Harness $harness, string $storagePath, array $case): array
{
    file_put_contents($storagePath, json_encode($case['storage_domains']));
    $app = $harness->bootFreshApp($storagePath);
    $key = (string) $app['config']['disposable-email.cache.key'];
    $app['cache']->store()->forever($key, $case['cache_domains']);

    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);

    return [
        'domains' => array_values($disposable->getDomains()),
    ];
}

function runCacheDisabled(Harness $harness, string $storagePath): array
{
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.enabled', false);
    });
    $key = (string) $app['config']['disposable-email.cache.key'];
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);

    return [
        'cache_entry' => $app['cache']->store()->get($key),
        'contains_yopmail' => in_array('yopmail.com', $disposable->getDomains(), true),
    ];
}

function runCacheSaveAndFlush(Harness $harness, string $storagePath, array $case): array
{
    $app = $harness->bootFreshApp($storagePath);
    $key = (string) $app['config']['disposable-email.cache.key'];
    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);
    $disposable->flushCache();
    $afterFlush1 = $app['cache']->store()->get($key);
    $disposable->saveToCache($case['domains']);
    $afterSave = $app['cache']->store()->get($key);
    $disposable->saveToCache([]);
    $afterEmptySave = $app['cache']->store()->get($key);
    $disposable->flushCache();
    $afterFlush2 = $app['cache']->store()->get($key);

    return [
        'after_initial_flush' => $afterFlush1,
        'after_save' => $afterSave,
        'after_empty_save' => $afterEmptySave,
        'after_second_flush' => $afterFlush2,
    ];
}

function runCacheInvalidRecovery(Harness $harness, string $storagePath, array $case): array
{
    file_put_contents($storagePath, json_encode($case['storage_domains']));
    $app = $harness->bootFreshApp($storagePath);
    $key = (string) $app['config']['disposable-email.cache.key'];
    $app['cache']->store()->forever($key, $case['invalid_value']);

    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);

    return [
        'domains' => array_values($disposable->getDomains()),
        'cached_after_bootstrap' => array_values((array) $app['cache']->store()->get($key)),
    ];
}

function runCacheWhitelistBypass(Harness $harness, string $storagePath, array $case): array
{
    $app = $harness->bootFreshApp($storagePath, function (Application $app) use ($case): void {
        $app['config']->set('disposable-email.whitelist', $case['whitelist']);
    });
    $key = (string) $app['config']['disposable-email.cache.key'];
    $app['cache']->store()->forever($key, $case['cache_domains']);

    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);

    return [
        'domains' => array_values($disposable->getDomains()),
        'yopmail_disposable' => $disposable->isDisposable('a@yopmail.com'),
    ];
}

function runCacheNamedStore(Harness $harness, string $storagePath): array
{
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.store', 'secondary');
    });
    $key = (string) $app['config']['disposable-email.cache.key'];
    $app['cache']->store('secondary')->forever($key, ['from-secondary.example']);

    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);

    return [
        'domains' => array_values($disposable->getDomains()),
        'default_store_value' => $app['cache']->store('array')->get($key),
    ];
}

function runStorageCorruptJson(Harness $harness, string $storagePath): array
{
    file_put_contents($storagePath, '{corrupt json');
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.enabled', false);
    });
    try {
        $app->make(DisposableDomains::class);
        return ['error' => null];
    } catch (\Throwable $e) {
        return ['error' => get_class($e)];
    }
}

function runFetcherDefault(string $casesDir, string $tmpDir, array $case): array
{
    $fetcher = new DefaultFetcher();
    $source = resolveCaseSource($case['source'], $casesDir);

    try {
        $result = @$fetcher->handle($source);
        return [
            'ok' => true,
            'domains' => $result,
            'error_class' => null,
            'error_message' => null,
        ];
    } catch (\Throwable $e) {
        return [
            'ok' => false,
            'domains' => null,
            'error_class' => get_class($e),
            'error_message' => sanitizeOutput($e->getMessage(), $casesDir, $tmpDir),
        ];
    }
}

function runCommandUpdate(Harness $harness, string $casesDir, string $tmpDir, string $storagePath, array $case): array
{
    if (isset($case['initial_storage'])) {
        file_put_contents($storagePath, json_encode($case['initial_storage']));
    }

    $targetStorage = $storagePath;
    if (! empty($case['unwritable_storage'])) {
        $targetStorage = $tmpDir . '/missing-parent/disposable_domains.json';
    } elseif (! empty($case['storage_is_directory'])) {
        // The parent is there, but the storage path itself is a directory, which `file_put_contents` cannot write.
        $targetStorage = $tmpDir . '/occupied/disposable_domains.json';
        mkdir($targetStorage, 0o777, true);
    }

    $app = $harness->bootFreshApp($targetStorage, function (Application $app) use ($casesDir, $case): void {
        $app['config']->set('disposable-email.cache.enabled', false);
        if (array_key_exists('sources', $case)) {
            $sources = $case['sources'];
            if (is_array($sources)) {
                $sources = array_map(fn ($s) => resolveCaseSource($s, $casesDir), $sources);
            }
            $app['config']->set('disposable-email.sources', $sources);
        }
        if (array_key_exists('legacy_source', $case)) {
            $app['config']->set('disposable-email.source', resolveCaseSource($case['legacy_source'], $casesDir));
        }
        if (($case['fetcher'] ?? null) === 'custom') {
            $app['config']->set('disposable-email.fetcher', ConformanceCustomFetcher::class);
        } elseif (($case['fetcher'] ?? null) === 'invalid') {
            $app['config']->set('disposable-email.fetcher', ConformanceInvalidFetcher::class);
        }
    });

    /** @var ConsoleKernel $kernel */
    $kernel = $app->make(ConsoleKernel::class);
    $output = new BufferedOutput();
    $command = $kernel->all()['disposable:update'];
    $description = $command->getDescription();

    $exceptionClass = null;
    $exceptionMessage = null;
    $exitCode = null;

    try {
        $exitCode = @$kernel->call('disposable:update', [], $output);
    } catch (\Throwable $e) {
        $exceptionClass = get_class($e);
        $exceptionMessage = sanitizeOutput($e->getMessage(), $casesDir, $tmpDir);
    }

    /** @var DisposableDomains $disposable */
    $disposable = $app->make(DisposableDomains::class);

    $storageExists = is_file($targetStorage);
    $storageContents = $storageExists ? json_decode((string) file_get_contents($targetStorage), true) : null;

    return [
        'description' => $description,
        'exit_code' => $exitCode,
        'exception_class' => $exceptionClass,
        'exception_message' => $exceptionMessage,
        'output_lines' => array_values(array_filter(
            array_map(
                fn (string $line): string => sanitizeOutput(trim($line), $casesDir, $tmpDir),
                explode("\n", trim($output->fetch()))
            ),
            fn (string $line): bool => $line !== ''
        )),
        'storage_exists' => $storageExists,
        'storage_contents' => $storageContents,
        'active_domains_count' => count($disposable->getDomains()),
        'active_domains' => count($disposable->getDomains()) <= 10 ? array_values($disposable->getDomains()) : '<BUNDLED>',
    ];
}

function runValidate(Harness $harness, string $storagePath, array $case): array
{
    $app = $harness->bootFreshApp($storagePath, function (Application $app): void {
        $app['config']->set('disposable-email.cache.enabled', false);
    });

    if (isset($case['translation'])) {
        Lang::addLines(['validation.indisposable' => $case['translation']], 'en');
    }

    if (isset($case['mx_records'])) {
        /** @var DisposableDomains $disposable */
        $disposable = $app->make(DisposableDomains::class);
        $records = $case['mx_records'];
        $disposable->setMxResolver(fn (string $domain): array => $records[$domain] ?? []);
    }

    $data = empty($case['omit_field']) ? ['email' => $case['value']] : [];

    if (! empty($case['rule_object'])) {
        $rule = new Indisposable();
        if (! empty($case['inspect_mx'])) {
            $rule->inspectMxRecords();
        }
        $rules = ! empty($case['nullable']) ? ['nullable', $rule] : [$rule];
    } else {
        $rules = is_array($case['rule']) ? $case['rule'] : (string) $case['rule'];
    }

    $validator = $app['validator']->make($data, ['email' => $rules]);

    return [
        'passes' => $validator->passes(),
        'first_error' => $validator->errors()->first('email'),
    ];
}

function runRuleSetParameters(): array
{
    $inspect = function (Indisposable $rule): bool {
        $prop = (new ReflectionClass($rule))->getProperty('inspectMxRecords');
        $prop->setAccessible(true);
        return (bool) $prop->getValue($rule);
    };

    $default = new Indisposable();
    $arrayLower = (new Indisposable())->setParameters(['mx']);
    $arrayUpper = (new Indisposable())->setParameters(['MX']);
    $variadic = (new Indisposable())->setParameters('other', 'Mx');
    $unknownOnly = (new Indisposable())->setParameters(['foo', 'bar']);
    $sticky = (new Indisposable())->setParameters(['mx'])->setParameters(['foo']);

    return [
        'default' => $inspect($default),
        'array_lower' => $inspect($arrayLower),
        'array_upper' => $inspect($arrayUpper),
        'variadic' => $inspect($variadic),
        'unknown_only' => $inspect($unknownOnly),
        'sticky_after_other' => $inspect($sticky),
    ];
}
