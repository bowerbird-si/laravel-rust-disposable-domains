#!/usr/bin/env sh
# Regenerates conformance/fixtures from propaganistas/laravel-disposable-email itself.
# Run through `scripts/kit parity regenerate`, which uses the PHP image pinned in parity.toml.
set -eu
cd "$(dirname "$0")/php"
composer install --no-interaction --no-progress --quiet
php -d memory_limit=1G generate.php
