## Why

Mirror fetch/push запускают системный `git` (`crates/git/src/git_binary.rs:1983-2017`), а `configure_remote_auth` в `crates/git/src/git_binary.rs:286-324` передаёт `GIT_SSH_COMMAND="ssh ..."` с ключом и строгими `known_hosts` параметрами. Текущий `Dockerfile:138-176` устанавливает Git в stage `server-rootfs`, собирает вручную runtime rootfs и копирует его в `FROM scratch`, но не устанавливает и не переносит OpenSSH client. Поэтому Git не находит `ssh` в опубликованном образе, хотя mirror credential path уже подготовлен.

## What changes

Добавить Debian `openssh-client` в установку пакетов server-rootfs stage, перенести `ssh` и необходимые runtime библиотеки в scratch rootfs, используя существующий `ldd`-сбор зависимостей. Сохранить текущую Git команду, SSH key handling и `StrictHostKeyChecking=yes`; не добавлять russh helper, sshd или OpenSSH server. Проверить оба runtime targets (`runtime` и `runtime-intelligence`). Репозиторный процесс публикации образов — `./build_and_push.sh` (`build_and_push.sh:38-42,54`); push образов выполняет человек после merge.

## Impact

Затрагиваются OpenSpec capability `repository-mirrors`, Dockerfile и image smoke/integration tests. Cargo dependencies и код `apps/server`/`crates/git` не меняются. Вне scope остаются SSH server/sshd, изменение credentials, Git mirror semantics, UI и отдельный Russh helper. Обновление базового Debian образа и его пакетный scan остаются частью image build/maintenance.