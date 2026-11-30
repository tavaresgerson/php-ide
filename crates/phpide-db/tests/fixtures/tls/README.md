Test-only TLS certificate: self-signed, for `localhost` and `127.0.0.1`,
valid until 2126. The key is public on purpose — it protects nothing. The
TLS bridge tests (`src/nosql/tls_bridge.rs`) serve it from a local echo
server.

Made with:

    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
      -days 36500 -subj "/CN=localhost" \
      -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
      -keyout localhost-key.pem -out localhost.pem
