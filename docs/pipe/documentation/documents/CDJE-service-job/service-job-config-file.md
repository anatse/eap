# Заполнение конфигурационного файла для Service job

Основные конфигурационные файлы Service job.

## Структура файла

environment.json представляет собой стандартный файл в формате JSON, который содержит ряд секций. Основная обязательная секция: **_"!__default"_**, в ней содержатся общие конфигурации, применимые для всех стендов текущего канала (параметр **CHANNEL** в job). Остальные секции – секции стенда: **_"mmv", "ift", ..._** (параметр **ENVIR** в job) являются опциональными и не требуют обязательного заполнения. Они в свою очередь содержат специфичные параметры для конкретного стенда, например, другое название идентификатора credentials для стенда **"psi"** или **"prom"**.

```json
{
    "!__default": {},
    "dev": {},
    "mmv": {},
    "ift": {},
    "nt": {},
    "psi": {},
    "prom": {},
    /* ... */
}
```

Внутри секции **_"!__default"_** существуют специальные конструкции для конфигурирования специфики конкретного сегмента сети (параметр **SEGMENT** в job):

```json
{
    "!__default": {
        "nexus_host": "https://host:port/<название стенда a>",
        "<название сегмента>": {
           "nexus_host": "https://host:port/<название сегмента>"
        }
    }
}
```

При выставленном значении **SEGMENT=<название сегмента>** в настройках job, скрипты будут вычитывать конфигурацию так:

```json
{
    "!__default": {
        "nexus_host": "https://host:port/<название сегмента>"
    }
}
```

Также в job есть возможность указать секцию сегмента внутри секции стенда. Например:

```json
{
    "!__default": {
        "nexus_host": "https://host:port/<название стенда a>",
        "<название сегмента>": {
            "nexus_host": "https://host:port/<название сегмента>",
          	"nexus_repo": "some_repo"
        },
        "<название стенда a>": {
            "<название сегмента>": {
           		"nexus_host": "https://host:port/<название стенда a>_<название сегмента>"
        	}
    	},
      	"<название стенда b>": {
          	"<название сегмента>": {
           		"nexus_host": "https://host:port/<название стенда b>_<название сегмента>"
        	}
        },
    }
}
```

В таком случае для `<a>` и `<b>` стендов в `<название сегмента>` будут заданы разные хосты Nexus, а репозиторий будет общий.
Порядок считывания параметров: __default -> сегмент -> стенд -> сегмент в стенде

## Параметры

### 1. Секция идентификаторов credentials

Управление ID credentials или его аналогом из HashiCorp (см. [инструкцию по настройке HashiCorp](../CDJE-hashicorp-integration/hashicorp-integration-setup.md)), который используется для доступа по API в SCM системы (**GitLab, Bitbucket**) и системы хранения артефактов (**Nexus**). 

```json
{
    "credentials": {
        "UserPassCreds": "user_pass_tech"
    }
}
```

### 2. Управление адресами дистрибутивов migration и common

Данная секция предназначена для управления GAV (groupID, artifactID, version) служебных и клиентских дистрибутивов.

+ Дистрибутив migration — JAR утилита миграции файлов. Используется как служебный модуль
+ Дистрибутив common (подробнее в [инструкции](../CDJE-developers-config-files/config-files-distrib.md))

Ниже представлены примеры значений:

```json
{
  "installer": {
      "common": {
        "groupId": "GroupID",
        "artifactId": "Common",
        "version": "D-01.001.00-*",
        "classifier": "distrib",
        "packaging": "zip"
      },
      "migration": {
        "groupId": "GroupID",
        "artifactId": "Migration",
        "version": "D-01.001.00-343",
        "classifier": "distrib",
        "packaging": "zip"
      }
    }
}
```

### 3. Секция набора сценариев (playbook)

Данная секция показывает список отображаемых сценариев (playbook)в для service job.

```json
{
    "playbooks_service": {
        "MIGRATION": {
            "id": 1
        },
        "JOBS_RECONF_ALL": {
            "id": 2
        },
        "MIGRATION_SUBSYSTEMS": {
            "id": 3
        },
        "SOFT_COMMON_MIGRATION": {
            "id": 4
        },
        "MERGE_COMMON_REPO": {
            "id": 5
        },
        "UPDATE_PLATFORM_CONF": {
            "id": 6
        },
        "MIGRATE_DEPLOY_SCRIPTS": {
            "id": 7
        }
    }
}
```

### Секция конфигурации адресов Nexus

Данная секция предназначена для возможности конфигурирования адресов Nexus. Используется для скачивания дистрибутивов common и migration.

```json
{
    "nexus_host": "https://host:port",
    "nexus_repo": "repositoryID",
    "nexus_timeout": 61,
    "nexusMavenMetadataAuth": "true",
    "nexusPathToArtifacts": "repository"
}
```

:::{attention}
Параметры `nexus_host`, `nexus_repo` и `nexusPathToArtifacts` являются обязательными.
:::

### Определение соответствия (mapping) наименования блока с файлом **_subsystems.json_**

Определение соответствия (mapping) выбранного CONFIG_DIR и файлов шаблонов подсистем subsystems_<...>.json, которые будут смигрированы в выбранный блок.  

```json
{
    "confdirToSubsystemsMapping": {
        "core": "_core.json",
        "efk": "_efk.json"
    }
}
```

### Режим миграции конфигураций

Переключатель **_migrateConfigurationWithPipeline_** управляет поведением Service job в части миграции пайплайна. 
+ В случае, если параметр содержит значение `true` — миграция пайплайна производится совместно с миграцией конфигурации (environment*.json).
+ Если параметр отсутствует или имеет значение `false` — миграция конфигурации производится отдельным этапом / шагом в COMMON артефакте.

Подробнее см. [инструкцию](R1.1-service-job-setup-for-multireference-installations.md).

```json
{
    "migrateConfigurationWithPipeline": true
}
```
