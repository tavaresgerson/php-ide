Test-only TLS certificate: self-signed, for `localhost` and `127.0.0.1`,
valid until 2126. The key is public on purpose — it protects nothing. The
TLS bridge tests (`src/nosql/tls_bridge.rs`) serve it from a local echo
server.

Made with:

    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
      -days 36500 -subj "/CN=localhost" \
      -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
      -keyout localhost-key.pem -out localhost.pem

The same key encrypted with the password `gate`, for the tests of
`tls::read_private_key`:

    openssl pkcs8 -topk8 -v2 aes-256-cbc -in localhost-key.pem \
      -out localhost-key-pkcs8-enc.pem -passout pass:gate
    openssl pkcs8 -topk8 -v2 aes-128-cbc -scrypt -in localhost-key.pem \
      -out localhost-key-pkcs8-scrypt.pem -passout pass:gate
    openssl ec -aes256 -in localhost-key.pem -out localhost-key-legacy-aes.pem -passout pass:gate
    openssl ec -des3 -in localhost-key.pem -out localhost-key-legacy-3des.pem -passout pass:gate
