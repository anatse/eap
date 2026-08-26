# 2. Использование шаблонизации при конфигурировании точек расширения

Для решения задач, при которых конфигурирование точки расширения должно зависеть от различных параметров
запуска Jenkins job, устанавливаемой подсистемы или прочего контекста, можно использовать встроенный механизм
шаблонизации.

:::{attention}
Использование шаблонизации недоступно для точки, расширяющей миграцию конфигурационных
файлов: `extend: MIGRATION_FP_CONF`, так как на текущем этапе нет контекста шаблонизации.
:::

Пример задач, которые можно решить при помощи использования шаблонизации в точках расширения:

1. Использовать параметры запущенной на установку подсистемы (из subsystems.json) для включения/выключения расширения в
   зависимости от наличия/отсутствия параметра, запуск расширения только для определенной версии подсистемы и прочее.
2. Передать в расширение дополнительный контекст, зависящий от переменных, указанных в common репозитории или
   environment.json

## 2.1 Условия использования

Использование шаблонизации возможно при соблюдении следующих условий:

- Шаблоны должны быть написаны в одну строку в значении параметра.
- До и после шаблонизации JSON должен оставаться well-formed (валидный JSON).
- Использование шаблонизации в ключах **запрещено**.
- Использование шаблонов в несколько строк **запрещено**, так как это ломает структуру JSON.

## 2.2 Доступный контекст шаблонизации

### 2.2.1 Переменные Jenkins

Ниже приведен пример плейсхолдеров, заменяющихся на реальные значения во время установки.

Из конфигурации запуска:

- `{{ env.CONFIG_DIR }}` — выбранная директория конфигураций;
- `{{ env.SYBSYSTEM }}` — наименование запущенной на установку подсистемы;
- `{{ env.DISTRIB_VERSION }}` — версия запущенной на установку подсистемы;
- `{{ env.OSE_CLUSTERS }}` — выбранные кластера для установки;
- `{{ env.PARAMS }}` — набор запущенных этапов развертывания (stages).

Из конфигурации Jenkins job:

- `{{ env.SEGMENT }}` — сегмент сети;
- `{{ env.ENVIR }}` — наименование стенда;
- `{{ env.CHANNEL }}` — наименование канала;
- `{{ env.CE }}` — наименование КЭ;
- `{{ env.SUBDIVISION }}` — наименование подразделения;
- `{{ env.NODE }}` — наименование агента Jenkins;
- `{{ env.CONFIG_DIR_LIST }}` — набор директорий конфигураций.

Список дополнительных плейсхолдеров для использования в точках расширения (модулях):

+ `{{ pwd }}` — путь к workspace в контексте запуска Jenkins Job
+ `{{ distr_unpack_dir }}` — путь к распакованному дистрибутиву компонента
+ `{{ common_scripts_dir }}` — путь к ролям Ansible из репозитория скриптов Ansible (поставляется совместно с пайплайном DOT)
+ `{{ common_repo }}` — путь к common-репозиторию стенда
+ `{{ common_distr }}` — путь к common-дистрибутиву
+ `{{ pipeline_repo }}` — путь к репозиторию pipeline
+ `{{ fp_repo }}` — путь к репозиторию устанавливаемого компонента

### 2.2.2 Глобальные переменные из common-дистрибутива

Существует несколько мест расположения глобальных переменных:

1. репозиторий глобальных настроек среды (common)
    + ansible/common.conf.yml
    + parameters/common.conf.yml
    + ansible/kafka/kafka_common.conf.yml

2. репозиторий настроек сервиса на среде
    + conf/custom_property.conf.yml

3. дистрибутив сервиса
    + package/conf/distrib.yml

Пример использования: `{{ my.param.value }}`.

### 2.2.3 Переменные из subsystems.json, environment.json

Хранятся в <репозитории глобальных настроек среды (common)> в файлах:

+ environment.json: `{{ param }}`
+ subsystems.json: `{{ fpConfig.param }}`. При ссылке на поле `app_name` необходимо использовать следующую
  конструкцию: `{{ fpConfig.app_name_dublicated }}`.

### 2.2.4 Служебные переменные из Deploy tools (CDJE) контекста

Служебные переменные предназначены для работы с оригинальными/измененными файлами дистрибутива, репозитория приложения
или репозитория стенда (common) по единообразному стилю. Переменные представляют собой пути до измененных/неизмененных
конфигураций. Переменные вида `processed` доступны после этапа "Шаблонизация конфигураций".

:::{attention}
Изменение содержимого директорий `original*` обязательно требуется производить только в маркерах, предназначенных для
изменения соответствующей директории.
Для origin_common это `rewite_common(originalCommonRepoPath)`, для `origin_distrib`
это `rewrite_distrib(originalDistribPath, originalAgentsDistribPath)`, для `app_repo`
это `rewrite_app_repo(originalAppRepoPath)`.
Изменение `origin_` на других этапах не приведет к изменению конфигураций.
:::

:::{attention}
Файлы, находящиеся в директориях Kubernetes/OpenShift, после этапа "Шаблонизация конфигураций" будут располагаться в
папках-кластерах, соответствующих конкретному развертыванию. А именно:
если на этапе запуска выбрана установка в кластера cluster1, cluster2, то по окончанию этапа шаблонизации (все что
относится к `processed`) файлы будут располагаться в директориях вида `{{ processedDistribPath }}/k8s/cluster1`
и `{{ processedDistribPath }}/k8s/cluster2`.
:::

К служебным переменным относятся:

+ `originalDistribPath`, содержащая путь до директории с оригинальными, неизмененными файлами дистрибутива (
  package/conf);
+ `processedDistribPath`, содержащая путь до директории с обработанными файлами дистрибутива (package/conf);
+ `originalCommonRepoPath`, содержащая путь до директории с оригинальным неизмененным репозиторием общих стендозависимых
  параметров;
+ `processedCommonRepoPath`, содержащая путь до директории с обработанными файлами репозитория общих стендозависимых
  параметров;
+ `originalAgentsDistribPath`, содержащая путь до директории с оригинальными неизмененными файлами дистрибутивов
  выбранных агентов, каждый дистрибутив должен располагаться в подкаталоге с именем, формирующимся
  из `groupId + artifactId` выбранного агента;
+ `processedAgentsDistribPath`, содержащая путь до директории с обработанными файлами дистрибутивов выбранных агентов,
  каждый дистрибутив должен располагаться в подкаталоге с именем, формирующимся из `groupId + artifactId` выбранного
  агента;
+ `originalAppRepoPath`, содержащая путь до директории с оригинальным неизменным репозиторием стендозависимых параметров
  приложения/компонента платформы;
+ `processedAppRepoPath`, содержащая путь до директории с измененным обработанным репозиторием стендозависимых
  параметров приложения/компонента платформы.

## 2.3 Пример использования шаблонизации

subsystems.json:

```json
{
  "TEST_FP": {
    "enable_extension": true,
    /* ... */
  }
}
```

environments.json:

```json
{
  "EXTENSION_POINT": {
    "enable": "{% if env.DISTRIB_VERSION == 'D-01.000.01-10' and fpConfig.enable_extension == true %}true{% else %}false{% endif %}",
    "run": {
      "ansible": [
        {
          "parameters": {
            "SYBSYSTEM": "{{ env.SYBSYSTEM }}",
            "DISTRIB_VERSION": "{{ env.DISTRIB_VERSION }}"
          }
        }
      ],
      /* ... */
    },
    /* ... */
  }
}
```

В данном случае, после шаблонизации и запуска, конфигурация будет аналогична следующей (при запуске с
параметрами `SYBSYSTEM: TEST_FP`, `DISTRIB_VERSION: D-01.000.01-10`):
environments.json:

```json
{
  "EXTENSION_POINT": {
    "enable": "true",
    "run": {
      "ansible": [
        {
          "parameters": {
            "SYBSYSTEM": "TEST_FP",
            "DISTRIB_VERSION": "D-01.000.01-10"
          }
        }
      ],
      /* ... */
    },
    /* ... */
  }
}
```

Пример использования при работе со служебными переменными `original` и `processed`.

В данном примере используется `originalCommonRepoPath`, чтобы добавить в процесс развертывания необходимый новый
параметр в `global.resources.conf`:

```json
{
  "EXAMPLE_EXT_POINT_COMMON_ORIG": {
    "enable": true,
    "description": "test",
    "visible": true,
    "withJobs": [
      "deploy"
    ],
    "extend": {
      "instead": [
        "rewrite_common"
      ]
    },
    "run": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "group": "local",
          "parameters": {
            "command_list": [
              "echo 'new_param=somevalue' >> '{{ originalCommonRepoPath }}/installer/system/efs/config/parameters/_global.resources.conf' "
            ]
          }
        }
      ]
    }
  }
}
```

Аналогично можно, например, добавить дополнительный макрос для шаблонизации в дистрибутив приложения, если это
необходимо.

```json
{
  "EXAMPLE_EXT_POINT_DISTRIB_ORIG": {
    "enable": true,
    "description": "test",
    "visible": true,
    "withJobs": [
      "deploy"
    ],
    "extend": {
      "instead": [
        "rewrite_distrib"
      ]
    },
    "run": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "group": "local",
          "parameters": {
            "command_list": [
              "echo '{% macro return_sorted_list(list) -%}{{ list | sort }}{% endmacro %}' > '{{ originalDistribPath }}/macros_and_templates/new_macro.j2' "
            ]
          }
        }
      ]
    }
  }
}
```

Для `processed`-сценариев можно сравнить результат шаблонизации с ожидаемым поведением, чтобы исключить некорректное
поведение на поставке приложения в среду. Например:

```json
{
  "EXAMPLE_EXT_POINT_DISTRIB_PROC": {
    "enable": true,
    "description": "test",
    "visible": true,
    "withJobs": [
      "deploy"
    ],
    "extend": {
      "instead": [
        "START_DEPLOY"
      ]
    },
    "run": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "group": "local",
          "parameters": {
            "command_list": [
              " if grep -q 80 '{{ processedDistribPath }}/k8s/<тут требуется указать имя кластера в который выполняется развертывание>/base/istio/config/egress/some-se.yaml'; then echo 'okay'; else exit 1; fi "
            ]
          }
        }
      ]
    }
  }
}
```
