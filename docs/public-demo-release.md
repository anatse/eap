# Публичное демо: выпуск и проверка

Цель — сделать первый запуск EAP воспроизводимым для посетителя GitHub. Это выпуск демонстрационного комплекта, не production-релиз платформы и не подтверждение автономной доставки.

## Gate 1 — проверка архива

На [GitHub Actions / Demo smoke](https://github.com/anatse/eap/actions/workflows/demo.yml) вручную выбрать `main` и нажать **Run workflow**. Workflow уже существует: он использует `scripts/package-demo.sh`, распаковывает архив, запускает `scripts/demo-smoke.sh` на Linux и загружает проверенный архив как artifact `eap-demo`.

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

PR #6 влит (54582d4). На момент проверки 2026-12-03 публичных релизов нет, для merge-коммита не обнаружен run с событием workflow_dispatch. Выпуск остаётся NOT RUN; запуск workflow и публикация релиза требуют действия через GitHub UI или CLI. Существующий workflow, smoke и упаковка не менялись.
