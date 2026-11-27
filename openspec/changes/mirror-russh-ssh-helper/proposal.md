## Why

Синхронизация зеркал запускает системный `git` из `crates/git/src/git_binary.rs:1983` и `:2017`; `configure_remote_auth` в `:286` выставляет `GIT_SSH_COMMAND`, ожидая исполняемый `ssh`. В образе server/server-intelligence этой команды нет, поэтому SSH remote не работает. Документация Git подтверждает, что `git fetch` и `git push` запускают команду из `GIT_SSH_COMMAND` вместо `ssh`: https://git-scm.com/docs/git.html. В workspace уже подключён `russh` (`apps/server/Cargo.toml:64`) для SSH-сервера.

## What changes

Добавить отдельный исполняемый SSH helper на `russh`, который совместим с аргументами SSH, передаваемыми Git, запускает remote `git-upload-pack`/`git-receive-pack` по SSH channel и передаёт stdin/stdout/stderr/status между Git и каналом. Mirror fetch/push остаются системным Git. Helper использует credential key и `known_hosts`, отклоняет неизвестный или несовпавший host key и не раскрывает содержимое ключа в argv или логах. Образ приложения включает helper; системный OpenSSH client не добавляется.

## Impact

Затрагиваются capability `repository-mirrors`, `apps/server` (Russh client helper и выбор пути helper), `crates/git` (настройка SSH transport для mirror-команд), Docker/build packaging и интеграционные тесты. Реализация не меняет HTTPS transport, Git ref semantics, push/pull policy, историю синхронизаций или UI. Архитектурный компромисс принят пользователем: helper запускается Git как отдельный дочерний процесс, тогда как сам SSH protocol исполняет библиотека `russh`.