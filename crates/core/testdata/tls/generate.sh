#!/usr/bin/env bash
# Makes the certificates of the HTTPS tests in crates/core/src/http_probe.rs:
#   ca.der        a CA that only the tests trust
#   leaf.der      its server certificate for probe.test and 127.0.0.1
#   leaf.key.der  the key of that certificate (PKCS#8) – for the tests only, it protects nothing
# Valid from 2020 to 2126, so no test depends on the date it runs. Needs openssl 3; writes into this folder:
#   crates/core/testdata/tls/generate.sh
set -euo pipefail
out=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
touch index.txt
echo 1000 > serial
cat > ca.cnf <<'CNF'
[ca]
default_ca = CA_default
[CA_default]
dir = .
database = ./index.txt
new_certs_dir = .
serial = ./serial
default_md = sha256
policy = policy_any
unique_subject = no
[policy_any]
commonName = supplied
[req]
distinguished_name = dn
prompt = no
[dn]
CN = wifi-wabbit test CA
[v3_ca]
basicConstraints = critical,CA:TRUE,pathlen:0
keyUsage = critical,keyCertSign
subjectKeyIdentifier = hash
[v3_leaf]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:probe.test,IP:127.0.0.1
CNF
span=(-startdate 20200101000000Z -enddate 21260101000000Z)
openssl ecparam -name prime256v1 -genkey -noout -out ca.key
openssl req -new -key ca.key -config ca.cnf -out ca.csr
openssl ca -batch -config ca.cnf -selfsign -in ca.csr -keyfile ca.key "${span[@]}" -extensions v3_ca -out ca.pem
openssl ecparam -name prime256v1 -genkey -noout -out leaf.ec.key
openssl pkcs8 -topk8 -nocrypt -in leaf.ec.key -outform DER -out leaf.key.der
openssl req -new -key leaf.ec.key -subj "/CN=probe.test" -out leaf.csr
openssl ca -batch -config ca.cnf -cert ca.pem -keyfile ca.key -in leaf.csr "${span[@]}" -extensions v3_leaf -out leaf.pem
openssl x509 -in ca.pem -outform DER -out "$out/ca.der"
openssl x509 -in leaf.pem -outform DER -out "$out/leaf.der"
cp leaf.key.der "$out/leaf.key.der"
echo "written to $out"
