# Validation-образ

Изолированная проверка Rust workspace использует образ
`localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache`.
В образе должны быть системные зависимости для native crates: `pkg-config`,
`libssl-dev`, `libsasl2-dev`, `zlib1g-dev`, `cmake` и компилятор.

## Сборка

На control-plane выполните:

```bash
VALIDATION_IMAGE=localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache

podman build --pull=never \
  --build-arg VALIDATION_BASE_IMAGE=docker.io/library/rust:1.98.1-slim-trixie \
  -f Dockerfile.validation \
  -t "$VALIDATION_IMAGE" .

minikube image load "$VALIDATION_IMAGE"
```

Если используется другой локальный базовый образ с уже загруженным Cargo
кэшем, передайте его через `VALIDATION_BASE_IMAGE`:

```bash
podman build --pull=never \
  --build-arg VALIDATION_BASE_IMAGE=localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache \
  -f Dockerfile.validation \
  -t "$VALIDATION_IMAGE" .
minikube image load "$VALIDATION_IMAGE"
```

После загрузки образа повторно запустите validation job у Merge Request.
`imagePullPolicy: IfNotPresent` позволит Job использовать локальный образ.
`cargo check -p server --tests` должен пройти этап `openssl-sys`, потому что
`pkg-config` и OpenSSL development headers уже установлены в образе.
