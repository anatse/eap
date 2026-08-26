# 5. Конфигурация точки расширения **rollout.yaml**

Конфигурация точки расширения включает в себя настройки запуска скрипта и описание необходимых переменных.
В конфигурации представлены отдельные скрипты для различных фаз выполнения пайплайна:
* `run` — обычный запуск точки расширения;
* `dryrun` — запуск совместно со сценариями **DRY_RUN** или **DRY_RUN_ONLY**.

## 5.1 Параметры конфигурации

Используемые параметры точки расширения:

| Параметр       |                       Значение по умолчанию                       | Описание                                       |
|:---------------|:-----------------------------------------------------------------:|:-----------------------------------------------|
| `DU_LIST`      |            `{{ applications.keys() \| join('','') }}`             | Выбранные единицы развертывания                |
| `TIMEOUT`      |               `{{ openshiftWaitForDeploySeconds }}`               | Время ожидания запуска всех перезапущенных POD |
| `SCRIPT_DIR`   | `{{ pipeline_repo }}/resources/ru/mycompany/extensions_source/cmd/k8s` | Директория со скриптами                        |
| `MANIFEST_DIR` |           `{{ processedDistribPath }}/package/conf/k8s`           | Директория с отрендеренными манифестами        |

## 5.2 Подключение

1. Разместите файл с конфигурацией точки расширения [rollout.yaml](resources/rollout/rollout.yaml) в common-репозитории. Например, в директории `includes/pvdot_extensions/rollout`.

2. В конфигурационном файле **environment.json** в секции `pipeline_extensions` подключите файл с конфигурацией точки расширения:
    ```json
    {
      "pipeline_extensions": {
        "ROLLOUT": {
          "$ref": "includes/pvdot_extensions/rollout/rollout.yaml",
          "enable": true,
          "description": "Перезапуск POD",
          "extend": {
            "instead": [
              "START_DEPLOY"
            ]
          },
          "withJobs": [
            "deploy"
          ],
          "failJobOnError": true,
          "whenSelected": []
        }
      }
    }
    ```

3. Обновите конфигурацию Jenkins Job, для этого запустите Jenkins Job без параметров.
После реконфигурации станет доступен сценарий с названием `ROLLOUT`.
