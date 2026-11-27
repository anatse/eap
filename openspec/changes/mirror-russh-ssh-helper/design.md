## Решения

### D1. Использовать OpenSSH client из системного пакета

Оставить текущий mirror transport: приложение запускает системный `git`, а Git вызывает клиент из `GIT_SSH_COMMAND`. Добавить пакет `openssh-client` в Debian Trixie stage, из которого собирается runtime rootfs. Включить `/usr/bin/ssh` и все нужные runtime библиотеки в scratch-образ. Не добавлять sshd и не обновлять `russh`: он используется сервером для входящих SSH-подключений и к mirror client path не относится.

### D2. Сохранить текущие ограничения безопасности

`crates/git/src/git_binary.rs::configure_remote_auth` уже задаёт `-F /dev/null`, временный `IdentityFile`, `IdentitiesOnly=yes`, `IdentityAgent=none`, `BatchMode=yes`, `StrictHostKeyChecking=yes`, явный `UserKnownHostsFile` и `GlobalKnownHostsFile=/dev/null`. Эта настройка остаётся источником правил. Системная конфигурация OpenSSH и ambient keys не должны влиять на зеркала. Ключ и known_hosts остаются временными файлами с режимом 0600 и удаляются после завершения операции; содержимое ключа не попадает в argv, URL, логи или ошибки.

### D3. Воспроизводимость образа и обновления

Пакет берётся из тех же Debian Trixie repositories, что и текущий `git` runtime. Существующий Dockerfile собирает `runtime` и `runtime-intelligence` из общего `server-rootfs`, а `./build_and_push.sh` собирает и публикует оба тега. Проверка должна убедиться, что оба targets содержат рабочий `ssh` и его shared libraries. Перед публикацией image scan должен учитывать установленную версию openssh-client; обновления Debian base/package проходят через штатную пересборку образа. Агент не запускает `./build_and_push.sh`, так как скрипт публикует образы; после merge это делает человек.

### D4. Доказательство

Сначала зафиксировать красный smoke/e2e тест на исходном runtime image: в нём отсутствует `ssh`, и SSH mirror operation завершается ошибкой запуска транспорта. После изменения Dockerfile собрать оба runtime targets и повторить тесты на реальных образах. Проверить успешные Git fetch и push к SSH remote с deploy key, отказ при несовпадающем host key, изоляцию от пользовательского `~/.ssh/config`/ambient keys и отсутствие ключа в argv/logs/errors. Отчёт включает команды build targets; публикационный прогон `./build_and_push.sh` выполняет оператор после merge.

### Границы

Изменение затрагивает только наличие OpenSSH client в runtime image. Оно не меняет Git transport implementation, credentials/API, pull/push ref semantics, echo guard, history, UI, import, server SSH endpoint или server cluster. Сервер и кластер агент не перезапускает.