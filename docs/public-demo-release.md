# Публичное демо: выпуск и проверка

Цель — сделать первый запуск EAP воспроизводимым для посетителя GitHub. Это выпуск демонстрационного комплекта, не production-релиз платформы и не подтверждение автономной доставки.

## Gate 1 — проверка архива

Исторический [GitHub Actions / Demo smoke](https://github.com/anatse/eap/actions/runs/47145456754) запускался вручную: workflow использовал `scripts/package-demo.sh`, распаковывал архив, запускал `scripts/demo-smoke.sh` на Linux и загружал проверенный архив как artifact `eap-demo`.

После синхронизации с dogfood master (`9f1b9a3`) файл `.github/workflows/demo.yml` отсутствует в текущем дереве. Оригинальные скрипты упаковки и smoke восстановлены, но CI workflow в рамках восстановления документации не меняется. Для нового выпуска требуется отдельно вернуть ручной workflow (его [исходная версия](https://github.com/anatse/eap/blob/da37b711d41cc64224df24395339fe4cf9a7bf7b/.github/workflows/demo.yml)) или согласовать эквивалентный прогон на чистом изолированном Linux-стенде с Docker Compose v2, curl, jq, Git и coreutils. Smoke использует фиксированные порты и удаляет собственные тестовые тома при завершении; не запускать на рабочем стенде.

Текущий checkout использует изменяемые теги приложения. Перед новым проверяемым выпуском требуется закрепить проверяемые образы по digest и повторить smoke на выбранном SHA. Исторический PASS не переносится на новый checkout.

Принимать только конкретный успешный run на коммите, выбранном для релиза. Smoke проверяет завершение seed, доступность API и Web, аутентифицированное клонирование и наличие исполняемого файла в демо-репозитории. Он не проверяет визуальный интерфейс браузером и не выполняет живой сценарий управляемых агентов.

- PASS: workflow завершился success; artifact доступен; записаны SHA коммита, URL run и контрольная сумма внутреннего `eap-demo.tar.gz`.
- FAIL: не публиковать архив; изучить вывод job и artifact состояния сервисов, если доступен; исправить выявленный дефект и повторить smoke.
- NOT RUN: не называть демо проверенным.

## Gate 2 — выпуск

1. Скачать artifact `eap-demo` из успешного run и извлечь внутренний файл `eap-demo.tar.gz` (не загружать внешний ZIP как архив демо).
2. Вычислить контрольную сумму: `sha256sum eap-demo.tar.gz > eap-demo.tar.gz.sha256`.
3. Создать черновик [GitHub Release](https://github.com/anatse/eap/releases/new) с новым тегом вида `demo-YYYYMMDD-<shortsha>`, указывающим точно на проверенный SHA, а не на более свежий HEAD.
4. Прикрепить архив и файл контрольной суммы. Указать ссылку на smoke run, проверенный SHA и границы проверки.
5. После ревью владельца опубликовать релиз и проверить доступность вложений без авторизации. Не заменять уже опубликованный проверенный архив другим содержимым под тем же тегом.

### Release notes (EN)

**EAP evaluation demo**

- Self-hosted Linux Docker Compose evaluation bundle with seeded repositories and a sample merge request.
- Verification: [link to successful Demo smoke run]; source commit: [full SHA].
- Checked: seed completion, API and web endpoints, authenticated Git clone.
- Not checked by this smoke: browser UI walkthrough, live multi-agent delivery, production deployment.
- Managed Kubernetes execution and validation require additional infrastructure.
- Install: [DEMO.md](https://github.com/anatse/eap/blob/main/DEMO.md).
- Source-available under BSL 1.1; see LICENSE. Production use requires separate licensing.

## Gate 3 — публичная проверка

После публикации проверить страницу релиза, скачать архив с публичной ссылки, сверить SHA-256 и убедиться, что инструкция соответствует вложению. На отдельной Linux-машине желательно выполнить вход в UI и открыть подготовленный MR. Если проверка интерфейса не выполнена, явно отметить это.

## Состояние

PR #6 влит (54582d4). **Gate 1: PASS** — 2026-12-03.

- Проверенный SHA: `54582d4b0158effcd57a102b3b097842df2ab3c2` (`main`).
- [Demo smoke run #47145456754](https://github.com/anatse/eap/actions/runs/47145456754), job #144392171124: success; журнал подтверждает `Demo seed completed` и `Demo API, Web and authenticated clone are ready`.
- Artifact `eap-demo` #15746960616: 155398 байт, не истёк. SHA-256 внешнего ZIP `4f813fc869d2031327f549e7ed5aa9dc9f768dca545c3676b893fafc02eb771a` совпал с API GitHub.
- Из ZIP извлечён единственный файл `eap-demo.tar.gz`, 155214 байт, SHA-256 `15773c4468ade10f165489403249f915a2c9a7146ffcca384ba799a2345e00b6`. Архив читается, содержит 265 записей и все семь ожидаемых путей упаковки. Подготовлен файл `eap-demo.tar.gz.sha256`.
- Опубликованный тег выпуска: `demo-20261203-54582d4` (точно на проверенный SHA).

**Gate 2: PASS / PUBLISHED** — [публичный релиз](https://github.com/anatse/eap/releases/tag/demo-20261203-54582d4) опубликован владельцем 2026-12-03 16:08:46 UTC. GitHub API подтверждает `draft=false`, `prerelease=false`, тег указывает на проверенный SHA. Оба вложения в состоянии `uploaded`; digest архива совпадает с SHA-256 артефакта smoke, размер 155214 байт. Файл контрольной суммы — 82 байта.

**Gate 3: PARTIAL** — метаданные, тег и digest сверены. Независимое скачивание без авторизации не подтверждено: curl из среды проверки завершился `Could not resolve host: github.com`, публичная страница через веб-проверку также недоступна. Браузерный сценарий и живые агенты не проверялись. На момент этого исторического выпуска workflow, smoke и упаковка не менялись. После синхронизации см. актуальное замечание в Gate 1.
