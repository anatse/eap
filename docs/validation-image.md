# Validation-образ

Изолированная проверка Rust workspace использует образ
`localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache`.
Он собирается на базе `clux/muslrust:1.98.1-stable` и содержит Rust 1.98.1,
native build-зависимости, LLVM/Clang из Ubuntu базового образа, musl toolchain,
статические OpenSSL и bzip2, а также заранее установленные Rust-инструменты.
Команда `rustup update` в образе не выполняется, поэтому версия Rust остаётся
зафиксированной базовым образом.

Важно: `clux/muslrust:1.98.1-stable` использует Ubuntu 26.04 (resolute).
Репозиторий `apt.llvm.org` пока не публикует для него LLVM 20, поэтому образ
использует штатные пакеты LLVM/Clang Ubuntu.

## Сборка и загрузка в Minikube

На control-plane выполните:

```bash
VALIDATION_IMAGE=localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache

podman build --pull=missing \
  --build-arg VALIDATION_BASE_IMAGE=clux/muslrust:1.98.1-stable \
  -f Dockerfile.validation \
  -t "$VALIDATION_IMAGE" .

minikube image load "$VALIDATION_IMAGE"
```

Проверить, что образ виден в containerd Minikube:

```bash
minikube image ls | rg 'rust-validation'
```

После загрузки образа повторно запустите validation job у Merge Request.
`imagePullPolicy: IfNotPresent` позволит Job использовать локальный образ.
Образ содержит C++ toolchain и зависимости для native crates, включая
`rdkafka-sys`, `openssl-sys` и `zstd-sys`.

Если базовый образ уже загружен локально и сборка должна быть полностью
офлайн, замените `--pull=missing` на `--pull=never`.

## Почему образ обязан содержать Node

Один validation job исполняет весь граф задач `.platform/tasks.yaml` в
**одном** образе, поэтому в нём должны быть не только Rust-инструменты, но и
Node 22 с зависимостями Chromium: задача `web-product-process-phase-result`
выполняет `cd web && npm ci && npx playwright install chromium && npx
playwright test`. Платформа не запускает отдельную задачу в отдельном образе —
поле `image` в `tasks.yaml` только переносится в манифест и не выбирает образ
исполнения.

Признак устаревшего образа — `exit code 127` и `sh: 1: npm: not found` в журнале
этой задачи. Копия в registry стенда могла быть собрана до появления стадии
`node-runtime` в `Dockerfile.validation`; тогда её нужно пересобрать командой
выше и загрузить в node, а не подтягивать из registry. Образ
`mcr.microsoft.com/playwright:v1.62.1-noble` для этой задачи не подходит по той
же причине: он не содержит Rust-toolchain, а граф исполняется одним образом.
