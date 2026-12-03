## ADDED Requirements

### Requirement: SSH mirror operations have an OpenSSH client in server images
<!-- id: REQ-MIR-001 -->
Источник: `Dockerfile:138-176`; `crates/git/src/git_binary.rs:286-324,1983-2017`; `build_and_push.sh:38-42,54`; https://git-scm.com/docs/git.html

Образы `server` и `server-intelligence` MUST содержать исполняемый OpenSSH client, доступный системному Git при mirror fetch и push по SSH. Существующий системный Git MUST оставаться исполнителем mirror операции; mirror credentials MUST продолжать задавать временный identity file и явный `known_hosts` с включённой host key verification. Runtime image MUST включать необходимые `ssh` shared libraries, даже если он собирается на базе `scratch`. Системная команда `sshd` не требуется.

#### Scenario: Git mirror transport запускает SSH в опубликованном образе
- **WHEN** mirror fetch или push запускается внутри собранного `server` либо `server-intelligence` образа с SSH remote и deploy key
- **THEN** системный Git находит `ssh`, выполняет операцию и синхронизирует refs при совпадении host key с настроенным `known_hosts`

#### Scenario: Неизвестный host key остаётся запрещённым
- **WHEN** remote предъявляет неизвестный или несовпадающий host key
- **THEN** mirror operation завершается отказом, несмотря на наличие OpenSSH client в образе

#### Scenario: Секреты не раскрываются после установки SSH client
- **WHEN** Git запускает SSH mirror operation с приватным deploy key
- **THEN** содержимое ключа отсутствует в argv, URL, tracing, логах и ошибках, а временные credential-файлы удаляются по окончании операции