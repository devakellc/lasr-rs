#!/bin/sh
# Makes the certificates of the test server (crates/lasrust-io/tests/test_server):
# a private CA, ca.pem, and a certificate for 127.0.0.1 and localhost that it
# signs, server.pem, with its key, server-key.pem; and other-name.pem, which
# the CA signs for other.example only, with the same key, for a test of a
# certificate that does not name the host. All are valid from
# 2026-01-01 to 2126-12-31, so that a clock running late does not see them as
# not yet valid. The CA's key is thrown away: nothing else is ever signed with
# it. Made with OpenSSL 3.0.13; run from this directory.
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/db"
touch "$work/db/index.txt"
echo 1000 > "$work/db/serial"
cat > "$work/ca.cnf" <<'EOF'
[ca]
default_ca = test
[test]
database = db/index.txt
serial = db/serial
new_certs_dir = .
default_md = sha256
policy = any
unique_subject = no
copy_extensions = none
[any]
commonName = supplied
[ca_ext]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign
subjectKeyIdentifier = hash
[server_ext]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = IP:127.0.0.1,DNS:localhost
authorityKeyIdentifier = keyid
subjectKeyIdentifier = hash
[other_ext]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:other.example
authorityKeyIdentifier = keyid
subjectKeyIdentifier = hash
EOF
here=$(pwd)
cd "$work"
dates="-startdate 20260101000000Z -enddate 21261231235959Z"
openssl ecparam -name prime256v1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out ca-key.pem
openssl req -new -key ca-key.pem -subj "/CN=lasrust test CA" -out ca.csr
# shellcheck disable=SC2086
openssl ca -batch -config ca.cnf -selfsign -keyfile ca-key.pem -in ca.csr \
    -extensions ca_ext $dates -notext -out ca.pem
openssl ecparam -name prime256v1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt -out server-key.pem
openssl req -new -key server-key.pem -subj "/CN=127.0.0.1" -out server.csr
# shellcheck disable=SC2086
openssl ca -batch -config ca.cnf -cert ca.pem -keyfile ca-key.pem -in server.csr \
    -extensions server_ext $dates -notext -out server.pem
openssl req -new -key server-key.pem -subj "/CN=other.example" -out other.csr
# shellcheck disable=SC2086
openssl ca -batch -config ca.cnf -cert ca.pem -keyfile ca-key.pem -in other.csr \
    -extensions other_ext $dates -notext -out other-name.pem
openssl verify -CAfile ca.pem server.pem other-name.pem
cp ca.pem server.pem server-key.pem other-name.pem "$here/"
