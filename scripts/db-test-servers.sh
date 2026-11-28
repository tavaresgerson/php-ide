#!/usr/bin/env bash
# Database servers for the phpide-db tests that need real servers, in Docker.
#
#   scripts/db-test-servers.sh up     # start (or reuse) them; prints the env
#   scripts/db-test-servers.sh env    # print the env only
#   scripts/db-test-servers.sh down   # remove the containers
#
#   eval "$(scripts/db-test-servers.sh up)" && cargo test -p phpide-db
#
# Servers:
#   phpide-pg      PostgreSQL 17, no TLS           127.0.0.1:55432
#   phpide-pg-tls  PostgreSQL 17, TLS (test CA)    127.0.0.1:55433
#   phpide-mysql   MySQL 8.4, its own TLS certs    127.0.0.1:53306
#   phpide-mariadb MariaDB 11.4 (LTS)              127.0.0.1:53307
#
# The PostgreSQL TLS certificate is issued by a throwaway CA for the name
# "localhost" only, so verify-full passes for localhost and fails for
# 127.0.0.1 (verify-ca passes for both).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIR="${PHPIDE_DB_TEST_DIR:-$ROOT/target/db-test}"
PG_IMAGE=postgres:17
MYSQL_IMAGE=mysql:8.4
MARIADB_IMAGE=mariadb:11.4

env_lines() {
  cat <<EOF
export PHPIDE_TEST_POSTGRES_URL=postgresql://postgres:gate@127.0.0.1:55432/phpide
export PHPIDE_TEST_MYSQL_URL=mysql://root@127.0.0.1:53306/phpide
export PHPIDE_TEST_MARIADB_URL=mysql://root@127.0.0.1:53307/phpide
export PHPIDE_TEST_POSTGRES_TLS_URL=postgresql://postgres:gate@localhost:55433/phpide
export PHPIDE_TEST_TLS_CA=$DIR/ca.crt
export PHPIDE_TEST_MYSQL_CA=$DIR/mysql-ca.pem
EOF
}

certificates() {
  mkdir -p "$DIR"
  [ -f "$DIR/server.crt" ] && return
  openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=phpide test CA" \
    -keyout "$DIR/ca.key" -out "$DIR/ca.crt" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
    -keyout "$DIR/server.key" -out "$DIR/server.csr" 2>/dev/null
  printf 'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n' \
    > "$DIR/server.ext"
  openssl x509 -req -in "$DIR/server.csr" -CA "$DIR/ca.crt" -CAkey "$DIR/ca.key" \
    -CAcreateserial -days 3650 -extfile "$DIR/server.ext" -out "$DIR/server.crt" 2>/dev/null
  chmod 644 "$DIR"/*.crt "$DIR"/*.key
}

running() { [ "$(docker inspect -f '{{.State.Running}}' "$1" 2>/dev/null)" = true ]; }

start() {
  local name=$1; shift
  if running "$name"; then return; fi
  if docker inspect "$name" >/dev/null 2>&1; then docker start "$name" >/dev/null; return; fi
  docker run -d --name "$name" "$@" >/dev/null
}

wait_for() {
  local what=$1; shift
  for _ in $(seq 1 90); do "$@" >/dev/null 2>&1 && return; sleep 1; done
  echo "$what did not start" >&2; exit 1
}

up() {
  certificates
  start phpide-pg -e POSTGRES_PASSWORD=gate -e POSTGRES_DB=phpide -p 127.0.0.1:55432:5432 "$PG_IMAGE"
  # The key must belong to the server user with mode 0600: copy it in first.
  start phpide-pg-tls -e POSTGRES_PASSWORD=gate -e POSTGRES_DB=phpide -p 127.0.0.1:55433:5432 \
    -v "$DIR:/certs:ro" --entrypoint bash "$PG_IMAGE" -c '
      install -o postgres -m 600 /certs/server.key /var/lib/postgresql/server.key &&
      install -o postgres -m 644 /certs/server.crt /var/lib/postgresql/server.crt &&
      exec docker-entrypoint.sh postgres -c ssl=on \
        -c ssl_cert_file=/var/lib/postgresql/server.crt -c ssl_key_file=/var/lib/postgresql/server.key'
  start phpide-mysql -e MYSQL_ALLOW_EMPTY_PASSWORD=yes -e MYSQL_DATABASE=phpide -p 127.0.0.1:53306:3306 "$MYSQL_IMAGE"
  start phpide-mariadb -e MARIADB_ALLOW_EMPTY_ROOT_PASSWORD=1 -e MARIADB_DATABASE=phpide \
    -p 127.0.0.1:53307:3306 "$MARIADB_IMAGE"
  wait_for phpide-pg docker exec phpide-pg pg_isready -U postgres -h 127.0.0.1
  wait_for phpide-pg-tls docker exec phpide-pg-tls pg_isready -U postgres -h 127.0.0.1
  wait_for phpide-mysql docker exec phpide-mysql mysql -uroot -h 127.0.0.1 -e 'SELECT 1'
  wait_for phpide-mariadb docker exec phpide-mariadb mariadb -uroot -h 127.0.0.1 -e 'SELECT 1'
  # MySQL generates its own CA at first start.
  docker cp phpide-mysql:/var/lib/mysql/ca.pem "$DIR/mysql-ca.pem" >/dev/null
  env_lines
}

down() {
  docker rm -f phpide-pg phpide-pg-tls phpide-mysql phpide-mariadb >/dev/null 2>&1 || true
}

case "${1:-up}" in
  up) up ;;
  env) env_lines ;;
  down) down ;;
  *) echo "usage: $0 [up|env|down]" >&2; exit 2 ;;
esac
