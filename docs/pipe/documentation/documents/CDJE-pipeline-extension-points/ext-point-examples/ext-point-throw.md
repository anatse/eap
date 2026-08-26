# 4.2. Прерывание сценария компонента Deploy tools (CDJE) модулем

В примере рассмотрен запуск модулей c последующим завершением CDJE: выполнение сервисной операцией, балансировка трафика и т.д.

В environment.json добавлен модуль, который выполняться перед скачиванием дистрибутива приложения:

```json
{
  "EXT_BEFORE_DISTR_DOWNLOAD": {
    "enable": true,
    "visible": true,
    "description": "Выполнение сервисной операции перед скачиванием дистрибутива приложения",
    "extend": {
      "before": [
        "DOWNLOAD_NEXUS_ARTIFACTS_APP_DISTR"
      ]
    },
    "withJobs": [
      "deploy"
    ],
    "failJobOnError": true,
    "whenSelected": [],
    "action": {
      "ansible": {
        "role": "{{common_scripts_dir}}/command",
        "parameters": {
          "command_list": [
            "****",
            "некая логика ",
            ""
          ]
        }
      }
    }
  }
}


```

Далее необходимо создать модуль, который будет завершать работу конвейера CDJE по выполнению `EXT_BEFORE_DISTR_DOWNLOAD`.

```json
{
  "EXT_DOWNLOAD_DISTR_FINISH": {
    "enable": true,
    "visible": false,
    "description": "Завершение джобы",
    "name": "Finish Jobs",
    "extend": {
      "instead": [
        "DOWNLOAD_NEXUS_ARTIFACTS_APP_DISTR"
      ]
    },
    "withJobs": [
      "deploy"
    ],
    "failJobOnError": true,
    "whenSelected": [
      {
        "or": [
          "EXT_BEFORE_DISTR_DOWNLOAD"
        ]
      }
    ],
    "parameters": {
      "ansible_default": true
    },
    "action": {
      "load": {
        "file": "{{ pipeline_repo }}/resources/.../jenkins_source/finish_job.groovy"
      }
    }
  }
}

```

Данный модуль сработает если в Jenkins UI был выбран параметр `EXT_BEFORE_DISTR_DOWNLOAD`.
Модуль `EXT_DOWNLOAD_DISTR_FINISH` заменит обязательный этап `DOWNLOAD_NEXUS_ARTIFACTS_APP_DISTR` и вызовет базовую точку
finish_job.groovy.

После выполнения модуля `EXT_DOWNLOAD_DISTR_FINISH` конвейер CDJE завершит работу успешно. 
