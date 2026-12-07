#!/bin/sh
# 在登录钥匙串里准备「Fay Local Signing」签名证书；已有就复用，绝不重新生成，否则 macOS 给 fay.app 的授权会作废
set -eu
umask 077
name='Fay Local Signing'
keychain=$(security default-keychain -d user | sed 's/^[[:space:]]*"//; s/"[[:space:]]*$//')
# find-certificate -c 是部分匹配，要比对完整名字，免得把「Fay Local Signing (old)」这类证书当成它
if security find-certificate -a -c "$name" "$keychain" 2>/dev/null | grep -qF "\"alis\"<blob>=\"$name\""; then
  echo "Reusing the existing \"$name\" certificate."
else
  work=$(mktemp -d "${TMPDIR:-/tmp}/fay-signing.XXXXXX")
  trap 'rm -rf "$work"' EXIT
  trap 'exit 1' INT TERM
  cat > "$work/cert.conf" <<'CONFIG'
[req]
prompt = no
distinguished_name = subject
x509_extensions = signing
[subject]
CN = Fay Local Signing
[signing]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
subjectKeyIdentifier = hash
CONFIG
  /usr/bin/openssl req -new -x509 -newkey rsa:3072 -sha256 -nodes -days 3650 \
    -config "$work/cert.conf" -keyout "$work/key.pem" -out "$work/cert.pem" 2> "$work/openssl.log" \
    || { cat "$work/openssl.log" >&2; exit 1; }
  cat "$work/key.pem" "$work/cert.pem" > "$work/identity.pem"
  # 私钥不可导出，只预先允许 /usr/bin/codesign 使用，签名时不会弹钥匙串密码框
  security import "$work/identity.pem" -k "$keychain" -f pemseq -x -T /usr/bin/codesign
fi
# 证书在但私钥丢了时这里找不到签名身份，grep 失败让脚本报错退出
security find-identity -p codesigning "$keychain" | grep -F "\"$name\""
