#!/bin/sh
# Runs a test binary in the image with Oracle Instant Client
# (scripts/db-test-servers.sh oracle builds it), so the Oracle tests load the
# client library without installing it here. Cargo calls this with
#
#   CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER=scripts/oracle-test-runner.sh
#
# The home folder and /tmp are shared (the build and the test files are
# there); the network is the host's (the servers listen on 127.0.0.1).
exec docker run --rm -i --network host --user "$(id -u):$(id -g)" \
  -v "$HOME:$HOME" -v /tmp:/tmp -w "$PWD" -e HOME \
  -e PHPIDE_TEST_ORACLE_URL -e RUST_BACKTRACE -e RUST_TEST_THREADS \
  phpide-oracle-client "$@"
