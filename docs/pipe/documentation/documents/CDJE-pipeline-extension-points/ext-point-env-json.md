# 1.2 Настройка в environment.json

На этапе конфигурирования точки на конкретной директории конфигураций можно управлять
следующими параметрами точки:
- включение/отключение;
- управление запуском;
- условие применения для определенного вида Job (`deploy`, `spo`, `elk`);
- поведение Job при возникновении ошибки внутри точки;
- настройки запуска скрипта и параметры, передающиеся в качестве контекста внутрь точки расширения.

Управление параметрами точек расширения производится в файле **environment.json** в
секции `"pipeline_extensions": {...}`.

Пример конфигурации (секцию необходимо расположить в `__default` или в секции вашего стенда, например ift/psi/prom/...)
точки расширения EXAMPLE_EXT_POINT. Количество точек расширений не ограничено:

:::{attention}
Параметры секции `"pipeline_extensions": {...}` в `"__default": {...}` и в секции стенда складываются между собой.
:::

Пример:

```json
{
  "pipeline_extensions": {
    "EXAMPLE_EXT_POINT": {
      "enable": false,
      "description": "Проверка GAC",
      "extend": {
        "instead": [
          "START_DEPLOY"
        ]
      },
      "run": {
        "ansible": [
          {
            "role": "{{common_scripts_dir}}/command",
            "parameters": {
              "command_list": [
                "mkdir -p test",
                "touch test/file.txt"
              ]
            }
          }
        ]
      }
    }
  }
}
```

## 1.2.1 Доступные парамеры управления точек расширения

**enable** — включение / выключение точки расширения.  
Необходимость заполнения: `нет`.  
Тип: `Boolean`.  
Доступные значения: `true` / `false` (по умолчанию `true`).  
Пример:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "enable": true,
    /* ... */
  }
}
```

**extend** — указание места вызова точки расширения.  
Необходимость заполнения: `да`.  
Тип: `Object`.  
Доступные значения: до — `before:[]` / после - `after:[]` / вместо — `instead:[]` / после неуспешного завершения
этапа — `after_failure:[]`.  
Пример использования `before` (запуск будет произведен **до** выполнения этапа / этапов):

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "extend": {
      "before": [
        "MIGRATION_FP_CONF"
      ]
    },
    /* ... */
  }
}
```

Пример использования `after` (запуск будет произведен **после** выполнения указанного этапа / этапов):

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "extend": {
      "after": [
        "MIGRATION_FP_CONF"
      ]
    },
    /* ... */
  }
}
```

Пример использования `instead` (запуск будет произведен **вместо** выполнения указанного этапа / этапов):

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "extend": {
      "instead": [
        "MIGRATION_FP_CONF"
      ]
    },
    /* ... */
  }
}
```

Пример использования `after_failure` (запуск будет произведен **после неуспешного завершения** указанного этапа /
этапов):

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "extend": {
      "after_failure": [
        "MIGRATION_FP_CONF"
      ]
    },
    /* ... */
  }
}
```

Допускается использование нескольких вариантов времени вызова в рамках одной точки:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "extend": {
      "before": [
        "DB_UPDATE"
      ],
      "after_failure": [
        "MIGRATION_FP_CONF",
        "OPENSHIFT_DEPLOY"
      ]
    },
    /* ... */
  }
}
```

При такой конфигурации точка расширения запустится **после выполнения** _DB_UPDATE_ и **после неуспешного завершения**
при выполнении этапа _MIGRATION_FP_CONF_ или _OPENSHIFT_DEPLOY_.

Совместно со списком этапов также в качестве времени запуска можно использовать [маркеры](ext-point-markers.md).

**withJobs** — для каких Jenkins job может запускаться точка расширения.  
Необходимость заполнения: `нет`.  
Тип: `List<String>`.  
Доступные значения: `deploy` / `spo` / `elk`.  
Пример:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "withJobs": [
      "deploy",
      "spo"
    ],
    /* ... */
  }
}
```

В данном случае, код точки расширения выполнится исключительно при запуске Deploy job или SPO job.

**failJobOnError** — завершение работы при неуспешном завершении работы точки расширения.  
Необходимость заполнения: `нет`.  
Тип: `Boolean`.  
Доступные значения: `true` / `false`.  
Пример:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "failJobOnError": true,
    /* ... */
  }
}
```

**timeout** — максимальное время выполнения точки расширения в секундах. При превышении этого значения точка
автоматически прекращает выполнение.  
Необходимость заполнения: `нет`.  
Тип: `Integer`.  
Доступные значения: `любое целое число (секунды)`.  
Пример:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "timeout": 60,
    /* ... */
  }
}
```

**visible** — Параметр определяет, будет ли точка расширения отображаться в виде сценария (playbook).
Если установлено `true`, то в интерфейсе запуска Jenkins job появится галочка с названием точки расширения.
В таком случае точка расширения будет запускаться только при выборе галочки со сценарием в интерфейсе.
Параметр  `whenSelected` при этом будет игнорироваться.  
Необходимость заполнения: `нет`.  
Тип: `Boolean`.  
Доступные значения: `true` / `false`.  
Пример:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "visible": true,
    /* ... */
  }
}
```

**description** — текстовое описание точки расширения.
Используется как описание функциональности точки расширения и для отображения описание в графическом интерфейсе
при `"visible": true`.  
Необходимость заполнения: `да`.  
Тип: `String`.  
Доступные значения: `Любое описание без использования спецсимволов`.  
Пример:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "description": "точка расширения, выполняющая функцию ...",
    /* ... */
  }
}
```

**whenSelected** — условие запуска точки расширения. Комбинирование этих элементов дает возможность создать точное
условие для запуска точки расширения.  
Необходимость заполнения: `нет`.  
Тип: `List<Object>`.

Доступные значения:
- `only:[]` — только;
- `and:[]` — и;
- `or:[]` — или;
- `not:[]` — не.

:::{attention}
Если оставить поле пустым, то есть в качестве значения указать пустой список `[]`, то точка будет запускаться при любых
выбранных сценариев (playbook).
:::

Например, при условии:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "whenSelected": [
      {
        "only": [
          "MIGRATION_FP_CONF",
          "MIGRATION_COMMON_CONF"
        ]
      }
    ],
    /* ... */
  }
}
```

Точка расширения выполнится тогда и только тогда, когда выбраны оба сценария (playbooks) **MIGRATION_FP_CONF** и *
*MIGRATION_COMMON_CONF** и никаких других (строгое соответствие).  
Если необходимо сохранить строгое соответствие, но, например включить `DEBUG`, то конфигурация может выглядеть так:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "whenSelected": [
      {
        "only": [
          "MIGRATION_FP_CONF",
          "MIGRATION_COMMON_CONF"
        ]
      },
      {
        "only": [
          "MIGRATION_FP_CONF",
          "MIGRATION_COMMON_CONF",
          "DEBUG"
        ]
      }
    ],
    /* ... */
  }
}
```

Другой пример описывает условие запуска только когда выбран **FP_CONF_CHECK** и любой из сценариев (playbooks) *
*OPENSHIFT_DEPLOY**, **OPENSHIFT_UPDATE_REPLICAS**:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    "whenSelected": [
      {
        "and": [
          "FP_CONF_CHECK"
        ],
        "or": [
          "OPENSHIFT_DEPLOY",
          "OPENSHIFT_UPDATE_REPLICAS"
        ]
      }
    ],
    /* ... */
  }
}
```

:::{attention}
Если в **condition** добавить `only` – то будет работать как "only" и игнорировать все что записано в "and", "or" и "
not".
:::

**allowedSecrets** — работа с секретами в точке расширения.  
Необходимость заполнения: `нет`.  
Тип: `list`.  
Подробнее об этом в разделе [Работа с секретами в точке расширения (allowedSecrets)](develop-ext-point.md).

**order** — приоритет вызова точек расширения с одинаковыми условиями запуска. Чем меньше приоритет, тем раньше
запустится расширение.
Необходимость заполнения: `нет`.  
Тип: `Integer`.
Значение по умолчанию: `Integer.MAX_VALUE` (такое расширение будет выполнено последним).
Особенности:
- Чем меньше значение `order`, тем раньше запускается расширение.
- Порядок применяется только при идентичных значениях `whenSelected` и `extend` у расширений.
- При одинаковых значениях в разных расширениях порядок их выполнения не гарантирован. Рекомендуется явно задавать порядок.

### Примеры

#### 1. Расширение point2 должно гарантированно запуститься после point1
```json
{
    "point1": { "order": 1 },
    "point2": { "order": 2 }
}
```
Итоговый порядок запуска: `point1 → point2`

---

#### 2. Расширение point3 без `order` всегда выполняется после расширений с заданным порядком 
```json
{
    "point1": { "order": 1 },
    "point2": { "order": 2 },
    "point3": {}
}
```
Итоговый порядок запуска: `point1 → point2 → point3`

---

#### 3. Расширение point4 с `order: 0` выполняется раньше остальных
```json
{
    "point1": { "order": 1 },
    "point2": { "order": 2 },
    "point3": {},
    "point4": { "order": 0 }
}
```
Итоговый порядок запуска: `point4 → point1 → point2 → point3`

---

#### 4. Расширения point4 и point5 имеют одинаковый `order`, поэтому порядок их запуска не гарантирован
```json
{
    "point1": { "order": 1 },
    "point2": { "order": 2 },
    "point3": {},
    "point4": { "order": 0 },
    "point5": { "order": 0 }
}
```
Итоговый порядок запуска: `point5 → point4 → point1 → point2 → point3` или `point4 → point5 → point1 → point2 → point3`.

**run** — описание вызова точки расширения.  
Тип: `Object`.  
Пример описания вызова точки расширения в формате **Ansible**:

```json
{
  "EXAMPLE_EXTENSION_POINT": {
    /* ..... */
    "run": {
      "ansible": [
        {
          // Путь до Ansible-роли
          "role": "{{common_scripts_dir}}/copy",
          // Inventory-группа хостов для обновления. По умолчанию local.
          "group": "sowa",
          "parameters": {
            "file_list": [
              {
                "source": "{{ distr_unpack_dir}}package/conf/data/sowa/",
                "target": "/home/sowa/"
              },
              {
                "source": "{{ distr_unpack_dir}}package/conf/data/sowa/list_value.yml",
                "target": "/home/sowa/config"
              }
            ]
          }
        },
        {
          // Путь до Ansible-роли
          "role": "{{common_scripts_dir}}/command",
          // Inventory группа хостов для обновления. По умолчанию local.
          "group": "sowa",
          "parameters": {
            "command_list": [
              "cd ${SOWA_HOME}",
              "sowa-config stopall",
              "unzip ${PROFILE_NAME}",
              "sowa-config --add ${PROFILE_NAME}",
              "sowa-config --config /home/sowa/config/list_value.yaml",
              "sowa-config --run ${PROFILE_NAME}",
              "sowa-config --status ${PROFILE_NAME}"
            ]
          }
        }
      ],
      /* ... */
    }
  }
```
