## ADDED Requirements

### Requirement: SSH mirrors use the bundled russh helper
<!-- id: REQ-MIR-001 -->
Источник: `crates/git/src/git_binary.rs:286,1983-2017`; `apps/server/Cargo.toml:64`; https://git-scm.com/docs/git.html

При SSH fetch или push внешнего зеркала платформа MUST сохранять системный `git` для Git операции и MUST использовать поставляемый в server image helper на библиотеке `russh` вместо системной команды `ssh`. Helper MUST поддерживать `ssh://` и scp-подобный URL, SSH exec вызовы Git для `git-upload-pack` и `git-receive-pack`, deploy key и нестандартный port. Проверка server host key по `known_hosts` MUST быть строгой: неизвестный либо несовпавший ключ MUST приводить к отказу. Содержимое ключа MUST NOT попадать в argv, URL, логи или текст ошибки; helper MUST NOT использовать ambient SSH keys/agent. Helper и временные SSH credential-файлы MUST включаться/удаляться через жизненный цикл mirror операции.

#### Scenario: SSH fetch и push без системного ssh
- **WHEN** системный Git выполняет fetch или push к приватному SSH remote с deploy key, а `ssh` отсутствует в `PATH`
- **THEN** Git использует bundled russh helper, операция завершается успешно, и refs remote синхронизируются

#### Scenario: Неизвестный host key
- **WHEN** SSH remote предъявляет ключ, отсутствующий в настроенном `known_hosts` или не совпадающий с ним
- **THEN** helper отклоняет соединение до запуска Git service command и возвращает безопасную диагностику

#### Scenario: Секрет не раскрывается при запуске helper
- **WHEN** mirror operation передаёт helper SSH deploy key
- **THEN** argv содержит только путь к временной credential записи, а не key bytes; key bytes отсутствуют в tracing/logs/errors и файл удаляется после завершения операции