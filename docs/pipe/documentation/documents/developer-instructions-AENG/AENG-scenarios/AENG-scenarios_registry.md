# Реестр сценариев

Существует опциональная возможность использования реестра сценариев. Для работы с ним
необходимо подготовить специальный файл формата JSON или YAML (по умолчанию registry.json). Данный файл не является обязательным, Jenkins job может работать без него.
Файл registry.json содержит описание списка сценариев и параметров для их запуска.

## Структура файла реестра

Файл реестра содержит набор параметров:
```json
{
  "any_param": {
            "type": "<text,checkbox,...>",
            "default": "",
            "description": "",
            "hidden": "true/false (optional)"
  }
}
```
должен содержать следующие обязательные параметры:
- *scenarioGitUrl* - ссылка на Git-репозиторий где расположен сценарий
- *scenarioGitBranch* - ветка сценария
- *scenarioFile* - путь до файла сценария

Пример:

<!-- start-scenarios-registry -->

```json
{
  "scenario_name": {
    "scenarioGitUrl": {
      "default": "ssh://<host>:<port>/<project>/installer-tests.git",
      "description": "Репозиторий со сценарием, ссылка в BitBucket",
      "hidden": true
    },
    "scenarioGitBranch": {
      "default": "branch",
      "description": "Ветка в которой располагается сценарий",
      "hidden": true
    },
    "scenarioFile": {
      "default": "./registry_test/main.yaml",
      "description": "Путь к файлу сценария",
      "hidden": true
    },
    "any_param": {
      "type": "text",
      "description": "тест"
    }
  }
}
```
```yaml
---
    scenario_name:
      scenarioGitUrl:
        default: ssh://<host>:<port>/<project>/installer-tests.git
        description: Репозиторий со сценарием, ссылка в BitBucket
        hidden: true
      scenarioGitBranch:
        default: branch
        description: Ветка в которой располагается сценарий
        hidden: true
      scenarioFile:
        default: ./registry_test/main.yaml
        description: Путь к файлу сценария
        hidden: true
      any_param:
        type: text
        description: тест
```

<!-- end-scenarios-registry -->

## Принцип работы

По умолчанию в Jenkins job Installer выполняется сценарий, указанный в поле `scenarioFile`.

Если `scenarioFile` не указан, сценарий можно выбрать из раскрывающегося списка в UI Jenkins (значения списка берутся из реестра сценариев по полям `name` и могут, например, иметь названия на русском языке, отражающие назначение сценария).

Если в качестве сценария выбран реестр сценариев (в том числе вариантом `scenarioFile`), происходит реконфигурация Jenkins job.

Если выбран конкретный сценарий, то в UI Jenkins job автоматически отображаются дополнительные параметры из реестра, соответствующие выбранному сценарию (при наличии). Их заполнение необязательно. При выполнении сценария будут использоваться только заполненные параметры, при этом они будут иметь приоритет над прочими параметрами, кроме интерактивно вводимых. Параметры, которые не были указаны, будут получены прежним образом (из `installer.properties`, секретов, ввода через UI, окружения и прочих источников).

Подробную информацию о Jenkins job для запуска можно узнать в разделе ["Installer job"](../../developer-instructions-AENG/index.md).