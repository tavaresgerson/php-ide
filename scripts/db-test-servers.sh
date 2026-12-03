#!/usr/bin/env bash
# Database servers for the phpide-db tests that need real servers, in Docker.
#
#   scripts/db-test-servers.sh up     # start (or reuse) them; prints the env
#   scripts/db-test-servers.sh env    # print the env only
#   scripts/db-test-servers.sh down   # remove the containers
#   scripts/db-test-servers.sh oracle # Oracle, apart (a large image)
#
#   eval "$(scripts/db-test-servers.sh up)" && cargo test -p phpide-db
#
# Servers:
#   phpide-pg      PostgreSQL 17, no TLS           127.0.0.1:55432
#   phpide-pg-tls  PostgreSQL 17, TLS (test CA)    127.0.0.1:55433
#   phpide-mysql   MySQL 8.4, its own TLS certs    127.0.0.1:53306
#   phpide-mariadb MariaDB 11.4 (LTS), TLS (test CA) 127.0.0.1:53307
#   phpide-redis   Redis 7, password "gate"        127.0.0.1:56379
#   phpide-redis-tls Redis 7, TLS only (test CA)   127.0.0.1:56380
#                  (a client certificate is optional, checked if sent)
#   phpide-mongo   MongoDB 7, user root/gate       127.0.0.1:57017
#   phpide-mongo-tls MongoDB 7, TLS only, no auth  127.0.0.1:57018
#                  (a client certificate is required)
#   phpide-mssql   SQL Server 2022, sa/Gate-Pass1, the test certificate
#                  (encryption optional)          127.0.0.1:51433
#   phpide-clickhouse ClickHouse 25.8, default/gate 127.0.0.1:58123 (HTTP), localhost:58443 (HTTPS)
#
# and, with `oracle`, only:
#   phpide-oracle  Oracle Database 23ai Free, phpide/gate in FREEPDB1
#                                                  127.0.0.1:51521
#   with the image phpide-oracle-client (Ubuntu with Oracle Instant Client)
#   that scripts/oracle-test-runner.sh runs the tests in, so the client
#   library is never installed on this machine:
#
#   eval "$(scripts/db-test-servers.sh oracle)"
#   CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER=scripts/oracle-test-runner.sh \
#     cargo test -p phpide-db oracle
#
# and the servers' dump and restore tools (target/db-test/tools/*), run in
# their images.
#
# The TLS certificate (PostgreSQL, MariaDB, Redis, MongoDB, SQL Server and
# ClickHouse) is issued by a
# throwaway CA for the name "localhost" only, so verify-full passes for
# localhost and fails for 127.0.0.1 (verify-ca passes for both). Next to the
# CA ($PHPIDE_TEST_TLS_CA): client.crt/client.key, a client certificate of
# the same CA (client.pem: both in one file), and stranger.crt/stranger.key,
# one of another CA, which the servers refuse; client-enc.key (PKCS#8) and
# client-legacy.key (traditional PEM) are client.key encrypted with the
# password "gate".
#
# A container whose settings changed in this script is created again.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIR="${PHPIDE_DB_TEST_DIR:-$ROOT/target/db-test}"
PG_IMAGE=postgres:17
MYSQL_IMAGE=mysql:8.4
MARIADB_IMAGE=mariadb:11.4
REDIS_IMAGE=redis:7-alpine
MONGO_IMAGE=mongo:7
MSSQL_IMAGE=mcr.microsoft.com/mssql/server:2022-latest
CLICKHOUSE_IMAGE=clickhouse/clickhouse-server:25.8
MSSQL_PASSWORD=Gate-Pass1
ORACLE_IMAGE=gvenzl/oracle-free:23-slim-faststart
ORACLE_CLIENT_IMAGE=ghcr.io/oracle/oraclelinux9-instantclient:23

env_lines() {
  cat <<EOF
export PHPIDE_TEST_POSTGRES_URL=postgresql://postgres:gate@127.0.0.1:55432/phpide
export PHPIDE_TEST_MYSQL_URL=mysql://root@127.0.0.1:53306/phpide
export PHPIDE_TEST_MARIADB_URL=mysql://root@127.0.0.1:53307/phpide
export PHPIDE_TEST_MARIADB_TLS_URL=mysql://root@localhost:53307/phpide
export PHPIDE_TEST_POSTGRES_TLS_URL=postgresql://postgres:gate@localhost:55433/phpide
export PHPIDE_TEST_TLS_CA=$DIR/ca.crt
export PHPIDE_TEST_MYSQL_CA=$DIR/mysql-ca.pem
export PHPIDE_TEST_REDIS_URL=redis://default:gate@127.0.0.1:56379/0
export PHPIDE_TEST_MONGO_URL=mongodb://root:gate@127.0.0.1:57017/phpide?authSource=admin
export PHPIDE_TEST_REDIS_TLS_URL=redis://default:gate@localhost:56380/0
export PHPIDE_TEST_MONGO_TLS_URL=mongodb://localhost:57018/phpide
export PHPIDE_TEST_SQLSERVER_URL=sqlserver://sa:$MSSQL_PASSWORD@127.0.0.1:51433/phpide
export PHPIDE_TEST_SQLSERVER_TLS_URL=sqlserver://sa:$MSSQL_PASSWORD@localhost:51433/phpide
export PHPIDE_TEST_CLICKHOUSE_URL=clickhouse://default:gate@127.0.0.1:58123/phpide
export PHPIDE_TEST_CLICKHOUSE_TLS_URL=clickhouse://default:gate@localhost:58443/phpide
export PHPIDE_TEST_PG_TOOLS=$DIR/tools/postgresql
export PHPIDE_TEST_MYSQL_TOOLS=$DIR/tools/mysql
export PHPIDE_TEST_MARIADB_TOOLS=$DIR/tools/mariadb
EOF
}

# Dump and restore tools as new as the servers (the system's may be older:
# pg_dump refuses a newer server), run from the servers' images. The home
# folder and /tmp are shared, so the files and password files they read and
# write are the same paths.
tool_wrapper() {
  local folder=$1 image=$2 tool=$3
  mkdir -p "$folder"
  {
    echo '#!/bin/sh'
    echo "# $tool from $image (scripts/db-test-servers.sh)."
    echo 'exec docker run --rm -i --network host --user "$(id -u):$(id -g)" \'
    echo '  -v "$HOME:$HOME" -v /tmp:/tmp -w "$PWD" -e HOME \'
    echo '  -e PGPASSFILE -e PGSSLMODE -e PGSSLROOTCERT -e PGCONNECT_TIMEOUT \'
    echo "  --entrypoint $tool $image \"\$@\""
  } > "$folder/$tool"
  chmod +x "$folder/$tool"
}

tools() {
  for tool in pg_dump pg_restore psql; do tool_wrapper "$DIR/tools/postgresql" "$PG_IMAGE" "$tool"; done
  for tool in mysqldump mysql; do tool_wrapper "$DIR/tools/mysql" "$MYSQL_IMAGE" "$tool"; done
  for tool in mariadb-dump mariadb; do tool_wrapper "$DIR/tools/mariadb" "$MARIADB_IMAGE" "$tool"; done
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

# A client certificate of the test CA, and one of a stranger CA.
client_certificates() {
  [ -f "$DIR/stranger.crt" ] && return
  printf 'basicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=clientAuth\n' \
    > "$DIR/client.ext"
  openssl req -newkey rsa:2048 -nodes -subj "/CN=phpide client" \
    -keyout "$DIR/client.key" -out "$DIR/client.csr" 2>/dev/null
  openssl x509 -req -in "$DIR/client.csr" -CA "$DIR/ca.crt" -CAkey "$DIR/ca.key" \
    -CAcreateserial -days 3650 -extfile "$DIR/client.ext" -out "$DIR/client.crt" 2>/dev/null
  cat "$DIR/client.crt" "$DIR/client.key" > "$DIR/client.pem"
  openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=stranger CA" \
    -keyout "$DIR/stranger-ca.key" -out "$DIR/stranger-ca.crt" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -subj "/CN=stranger" \
    -keyout "$DIR/stranger.key" -out "$DIR/stranger.csr" 2>/dev/null
  openssl x509 -req -in "$DIR/stranger.csr" -CA "$DIR/stranger-ca.crt" -CAkey "$DIR/stranger-ca.key" \
    -CAcreateserial -days 3650 -extfile "$DIR/client.ext" -out "$DIR/stranger.crt" 2>/dev/null
  chmod 644 "$DIR"/*.crt "$DIR"/*.key "$DIR/client.pem"
}

# The client key encrypted with a password, in both PEM forms.
encrypted_keys() {
  [ -f "$DIR/client-legacy.key" ] && return
  openssl pkcs8 -topk8 -v2 aes-256-cbc -in "$DIR/client.key" -out "$DIR/client-enc.key" \
    -passout pass:gate 2>/dev/null
  openssl rsa -aes256 -traditional -in "$DIR/client.key" -out "$DIR/client-legacy.key" \
    -passout pass:gate 2>/dev/null
  chmod 644 "$DIR/client-enc.key" "$DIR/client-legacy.key"
}

# MongoDB takes the certificate and its key in one file.
mongo_pem() {
  [ -f "$DIR/server.pem" ] || cat "$DIR/server.crt" "$DIR/server.key" > "$DIR/server.pem"
  chmod 644 "$DIR/server.pem"
}

running() { [ "$(docker inspect -f '{{.State.Running}}' "$1" 2>/dev/null)" = true ]; }

# SQL Server runs as its own user (10001): copies of the certificate it can
# read, and the settings that make it use them.
mssql_files() {
  install -m 644 "$DIR/server.crt" "$DIR/mssql.crt"
  install -m 644 "$DIR/server.key" "$DIR/mssql.key"
  printf '[network]\ntlscert = /certs/mssql.crt\ntlskey = /certs/mssql.key\ntlsprotocols = 1.2\nforceencryption = 0\n' \
    > "$DIR/mssql.conf"
}

# ClickHouse's HTTPS port, with the test certificate.
clickhouse_files() {
  cat > "$DIR/clickhouse-tls.xml" <<'XML'
<clickhouse>
  <https_port>8443</https_port>
  <openSSL>
    <server>
      <certificateFile>/certs/server.crt</certificateFile>
      <privateKeyFile>/certs/server.key</privateKeyFile>
      <verificationMode>none</verificationMode>
      <loadDefaultCAFile>false</loadDefaultCAFile>
    </server>
  </openSSL>
</clickhouse>
XML
}

mssql() {
  docker exec phpide-mssql /opt/mssql-tools18/bin/sqlcmd -S localhost -U sa -P "$MSSQL_PASSWORD" -C "$@"
}

# Starts (or reuses) a container; one made with other settings is replaced.
start() {
  local name=$1; shift
  local settings
  settings=$(printf '%s\n' "$@" | sha256sum | cut -c1-16)
  if docker inspect "$name" >/dev/null 2>&1; then
    if [ "$(docker inspect -f '{{index .Config.Labels "phpide.settings"}}' "$name")" = "$settings" ]; then
      running "$name" || docker start "$name" >/dev/null
      return
    fi
    docker rm -f "$name" >/dev/null
  fi
  docker run -d --name "$name" --label "phpide.settings=$settings" "$@" >/dev/null
}

wait_for() {
  local what=$1; shift
  for _ in $(seq 1 90); do "$@" >/dev/null 2>&1 && return; sleep 1; done
  echo "$what did not start" >&2; exit 1
}

up() {
  certificates
  client_certificates
  encrypted_keys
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
    -p 127.0.0.1:53307:3306 -v "$DIR:/certs:ro" "$MARIADB_IMAGE" \
    --ssl-cert=/certs/server.crt --ssl-key=/certs/server.key --ssl-ca=/certs/ca.crt
  start phpide-redis -p 127.0.0.1:56379:6379 "$REDIS_IMAGE" redis-server --requirepass gate
  start phpide-redis-tls -p 127.0.0.1:56380:6379 -v "$DIR:/certs:ro" "$REDIS_IMAGE" \
    redis-server --requirepass gate --port 0 --tls-port 6379 --tls-auth-clients optional \
      --tls-cert-file /certs/server.crt --tls-key-file /certs/server.key \
      --tls-ca-cert-file /certs/ca.crt
  start phpide-mongo -e MONGO_INITDB_ROOT_USERNAME=root -e MONGO_INITDB_ROOT_PASSWORD=gate \
    -p 127.0.0.1:57017:27017 "$MONGO_IMAGE"
  mongo_pem
  start phpide-mongo-tls -p 127.0.0.1:57018:27017 -v "$DIR:/certs:ro" "$MONGO_IMAGE" \
    mongod --bind_ip_all --tlsMode requireTLS --tlsCertificateKeyFile /certs/server.pem \
      --tlsCAFile /certs/ca.crt
  mssql_files
  start phpide-mssql -e ACCEPT_EULA=Y -e MSSQL_SA_PASSWORD="$MSSQL_PASSWORD" -e MSSQL_PID=Developer \
    -p 127.0.0.1:51433:1433 -v "$DIR:/certs:ro" -v "$DIR/mssql.conf:/var/opt/mssql/mssql.conf:ro" \
    "$MSSQL_IMAGE"
  clickhouse_files
  start phpide-clickhouse -e CLICKHOUSE_USER=default -e CLICKHOUSE_PASSWORD=gate \
    -e CLICKHOUSE_DB=phpide -e CLICKHOUSE_DEFAULT_ACCESS_MANAGEMENT=1 \
    --ulimit nofile=262144:262144 -p 127.0.0.1:58123:8123 -p 127.0.0.1:58443:8443 \
    -v "$DIR:/certs:ro" -v "$DIR/clickhouse-tls.xml:/etc/clickhouse-server/config.d/phpide-tls.xml:ro" \
    "$CLICKHOUSE_IMAGE"
  wait_for phpide-pg docker exec phpide-pg pg_isready -U postgres -h 127.0.0.1
  wait_for phpide-pg-tls docker exec phpide-pg-tls pg_isready -U postgres -h 127.0.0.1
  wait_for phpide-mysql docker exec phpide-mysql mysql -uroot -h 127.0.0.1 -e 'SELECT 1'
  wait_for phpide-mariadb docker exec phpide-mariadb mariadb -uroot -h 127.0.0.1 -e 'SELECT 1'
  wait_for phpide-redis docker exec phpide-redis redis-cli -a gate --no-auth-warning ping
  wait_for phpide-mongo docker exec phpide-mongo mongosh --quiet -u root -p gate \
    --authenticationDatabase admin --eval 'db.runCommand({ ping: 1 }).ok'
  wait_for phpide-redis-tls docker exec phpide-redis-tls redis-cli --tls --cacert /certs/ca.crt \
    -h localhost -a gate --no-auth-warning ping
  wait_for phpide-mongo-tls docker exec phpide-mongo-tls mongosh --quiet --tls \
    --tlsCAFile /certs/ca.crt --tlsCertificateKeyFile /certs/client.pem --host localhost \
    --eval 'db.runCommand({ ping: 1 }).ok'
  wait_for phpide-mssql mssql -Q 'SELECT 1'
  mssql -Q "IF DB_ID('phpide') IS NULL CREATE DATABASE phpide" >/dev/null
  # Readers see the last committed rows instead of waiting for a writer's
  # locks (as in Azure SQL): the gates read while a transaction is open.
  mssql -Q "ALTER DATABASE phpide SET READ_COMMITTED_SNAPSHOT ON WITH ROLLBACK IMMEDIATE" >/dev/null
  wait_for phpide-clickhouse docker exec phpide-clickhouse clickhouse-client --password gate -q 'SELECT 1'
  wait_for "ClickHouse's HTTPS port" bash -c 'exec 3<>/dev/tcp/127.0.0.1/58443'
  # MySQL generates its own CA at first start.
  docker cp phpide-mysql:/var/lib/mysql/ca.pem "$DIR/mysql-ca.pem" >/dev/null
  tools
  env_lines
}

# The Oracle Client libraries from Oracle's image, on the Ubuntu the tests
# are built on (scripts/oracle-test-runner.sh).
oracle_client() {
  docker build -q -t phpide-oracle-client - >/dev/null <<EOF
FROM ubuntu:24.04
COPY --from=$ORACLE_CLIENT_IMAGE /usr/lib/oracle/23/client64/lib /opt/oracle
COPY --from=$ORACLE_CLIENT_IMAGE /usr/lib64/libaio.so.1.0.1 /opt/oracle/libaio.so.1
ENV LD_LIBRARY_PATH=/opt/oracle
EOF
}

oracle() {
  start phpide-oracle -e ORACLE_PASSWORD=gate -e APP_USER=phpide -e APP_USER_PASSWORD=gate \
    -p 127.0.0.1:51521:1521 "$ORACLE_IMAGE"
  wait_for phpide-oracle docker exec phpide-oracle healthcheck.sh
  # The V$ views for actual plans; materialized views.
  docker exec -i phpide-oracle sqlplus -s -L system/gate@FREEPDB1 >/dev/null <<'SQL'
GRANT SELECT_CATALOG_ROLE, CREATE MATERIALIZED VIEW TO phpide;
EXIT
SQL
  oracle_client
  echo "export PHPIDE_TEST_ORACLE_URL=oracle://phpide:gate@127.0.0.1:51521/FREEPDB1"
}

down() {
  docker rm -f phpide-pg phpide-pg-tls phpide-mysql phpide-mariadb phpide-redis phpide-mongo \
    phpide-redis-tls phpide-mongo-tls phpide-mssql phpide-clickhouse phpide-oracle >/dev/null 2>&1 || true
}

case "${1:-up}" in
  up) up ;;
  env) mkdir -p "$DIR"; tools; env_lines ;;
  down) down ;;
  oracle) oracle ;;
  *) echo "usage: $0 [up|env|down|oracle]" >&2; exit 2 ;;
esac
