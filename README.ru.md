# Enterprise Git Platform

**[English](README.md) · Русский**

Платформа хранит Git-репозитории и связывает требования OpenSpec, работу агента и результаты проверок в merge request (MR).

## От требования до проверки в MR

В [сценарии истечения сессии](docs/agent-delivery.md#требование-проверка-и-mr) требование `REQ-AUTH-001` задаёт отказ для истёкшей сессии. Агент меняет реализацию, запускает настроенную проверку и открывает MR со ссылкой на требование. Ревьюер изучает diff и открывает результат проверки во вкладке **Builds**.

![Во вкладке Builds показана успешная проверка agent/validate для MR об истечении сессии](docs/images/requirement-check.png)

## Попробовать

- [Установка демо](docs/ru/demo-install.md) через Docker Compose на Linux.
- Образы приложения на [Docker Hub](https://hub.docker.com/r/anatolse/entegit).
- [Руководство пользователя](docs/ru/manual/00-index.md), [спецификации OpenSpec](openspec/specs/) и [сравнение с OpenSpec и Orca](docs/spec-workflows.md#русский).
- [Сборка и проверка изменений](CONTRIBUTING.md).

Исходники распространяются под [Business Source License 1.1](LICENSE) для непромышленного использования. Дата перехода и следующая лицензия указаны в тексте лицензии.
