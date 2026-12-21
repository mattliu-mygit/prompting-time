# Sourced by deploy/Dockerfile at the start of each step that downloads. When the build got
# `--secret id=build-ca,src=<pem>` (deploy/deploy.sh passes the certificates this Mac trusts, so
# a TLS-inspecting proxy's re-signed connections verify), the step's curl, git, cargo and npm
# trust them too. The bundle lives in a tmpfs mount, so no image layer keeps it.
if [ -s /run/secrets/build-ca ]; then
  cat /etc/ssl/certs/ca-certificates.crt /run/secrets/build-ca > /run/build-ca/bundle.pem
  export CURL_CA_BUNDLE=/run/build-ca/bundle.pem
  export GIT_SSL_CAINFO=/run/build-ca/bundle.pem
  export CARGO_HTTP_CAINFO=/run/build-ca/bundle.pem
  export NODE_EXTRA_CA_CERTS=/run/secrets/build-ca
fi
