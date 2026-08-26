# 3. Разработка модулей для компонента Deploy tools (CDJE)

Возможно размещение собственных Ansible-ролей в одном из источников: в дистрибутиве, в common-репозитории, в репозитории
конфигураций подсистемы. В пользовательских ролях можно реализовать собственную логику.
Кроме того, можно воспользоваться уже готовыми ролями (про существующие роли подробнее в разделе 2.1).

Список дополнительных плейсхолдеров для использования в точках расширения (модулях):

+ `{{ pwd }}` — путь к workspace в контексте запуска Jenkins Job
+ `{{ distr_unpack_dir }}` — путь к распакованному дистрибутиву компонента
+ `{{ common_scripts_dir }}` — путь к ролям Ansible из репозитория скриптов Ansible (поставляется совместно с CDJE)
+ `{{ common_repo }}` — путь к common-репозиторию стенда
+ `{{ common_distr }}` — путь к common-дистрибутиву
+ `{{ pipeline_repo }}` — путь к репозиторию pipeline
+ `{{ fp_repo }}` — путь к репозиторию устанавливаемого компонента

Подробнее о том, как использовать шаблоны, можно прочитать в
разделе [2. Использование шаблонизации при конфигурировании точек расширения](template-ext-point.md).

## 3.1 Базовые Ansible-роли, поставляющиеся в составе компонента Deploy tools (CDJE)

+ **command** — Роль позволяет выполнить Bash-команду на Jenkins slave или на удаленном хосте указанной в поле group группы
+ **copy** — Роль позволяет переносить файлы на любой удаленный хост (указанный в поле `group` группы) с окружения Jenkins job.

Базовые роли располагаются по пути `{{ common_scripts_dir }}`, для использования встроенных ролей в `run: ansible`
необходимо использовать следующую конструкцию:

```json
{
  "role": "{{common_scripts_dir}}/command"
}
```

В следующих разделах можно найти более подробную информацию про использование встроенных ролей.

### 3.1.1 Роль command

Роль позволяет выполнить Bash-команду на Jenkins slave или на удаленном хосте указанной в поле group группы

Пример конфигурирования роли command:

```json
{
  "run": {
    "ansible": [
      {
        "role": "{{common_scripts_dir}}/command",
        "parameters": {
          "command_list": [
            "{{ distr_unpack_dir }}/my-script.sh --username $EFS_DB_POSTGRE_ADMIN --password $EFS_DB_POSTGRE_ADMIN --mode $UPLOAD"
          ],
          "UPLOAD": "stdin"
        }
      }
    ]
  }
}
```

Конфигурирование точки расширения происходит через объект `parameters`, содержащий два поля: `command_list` и `parameters`.

Рассмотрим каждое из них:

**command_list** — список команд Bash. Команды выполняются последовательно, начиная с первого элемента  
Необходимость заполнения: `да`  
Тип: `List`  
Пример:

```json
{
  "parameters": {
    "command_list": [
      "cd $SOWA_HOME",
      "sowa-config stopall",
      "unzip $PROFILE_NAME",
      "sowa-config --add ${PROFILE_NAME}",
      "sowa-config --config /home/sowa/config/list_value.yaml",
      "sowa-config --run ${PROFILE_NAME}",
      "sowa-config --status ${PROFILE_NAME}"
    ]
  }
}
```

**parameters** — переменные окружения  
Необходимость заполнения: `нет`  
Тип: `Object`  
Пример:

```json
{
  "parameters": {
    "key": "value",
    "key2": "value2"
  }
}
```

### 3.1.2 Роль copy

Роль позволяет переносить файлы на любой удаленный хост (указанный в поле group группы) из окружения Jenkins job.

Пример конфигурирования роли copy:

```json
{
  "run": {
    "ansible": [
      {
        "role": "{{ common_scripts_dir }}/copy",
        "group": "sowa",
        "parameters": {
          "file_list": [
            {
              "source": "{{ distr_unpack_dir }}package/conf/data/sowa/",
              "target": "/home/sowa/"
            },
            {
              "source": "{{ distr_unpack_dir }}package/conf/data/sowa/list_value.yml",
              "target": "/home/sowa/config",
              "template": true
            }
          ]
        }
      }
    ]
  }
}
```

Конфигурирование точки расширения происходит через объект `parameters`, содержащем поле: `file_list`.


**file_list** — содержит массив объектов копирования  
Необходимость заполнения: `да`  
Тип: `List<Object>`  
Пример:

```json
{
  "parameters": {
    "file_list": [
      {
        "source": "{{ distr_unpack_dir }}/package/conf/data/sowa/",
        "target": "/home/sowa/"
      }
    ]
  }
}
```

При таком заполнении параметра, будет скопировано все содержимое директории `{{ distr_unpack_dir }}/package/conf/data/sowa/` в директорию `/home/sowa/` на удаленный сервер.

Поля `source` и `target` обязательные и задают исходную и конечную директорию копирования. Параметр `mode` — опциональный и позволяет задать атрибуты доступа к файлу:

```json
{
  "file_list": [
    {
      "source": "{{ distr_unpack_dir }}/package/conf/data/sowa/",
      "target": "/home/sowa/",
      "mode": "0644"
    }
  ]
}
```

Роль **copy** поддерживает механизм шаблонизации копируемых файлов.

```json
{
  "file_list": [
    {
      "source": "{{ distr_unpack_dir }}/package/conf/data/sowa/one_file.conf",
      "target": "/home/sowa/config",
      "template": true
    }
  ]
}
```

:::{attention}
В режиме шаблонизации поле `source` должно содержать путь к файлу — за раз шаблонизируется только один файл.
:::

#### Обращение к блоку copy_files из distrib.yml в точке расширения**

В файле дистрибутива компонента **_distrib.yml_** может быть объявлен блок `copy_files` и использоваться в качестве источника данных для точки расширения.
Это позволяет на уровне дистрибутива компонента управлять копируемыми файлами и директориями.

Пример (файл distrib.yml из дистрибутива компонента):

```yaml
...
copy_files:
  role_id:
    file: "{{ distr_unpack_dir }}/package/conf/vm/secrets/approle_role_id"
    target: "{{ tmp_secrets_path }}"
    template: true
  wrapped_token:
    file: "{{ distr_unpack_dir }}/package/conf/vm/secrets/approle_wrapped_secret_id"
    target: "{{ tmp_secrets_path }}"
    template: true
  ca_certs:
    file: "{{ distr_unpack_dir }}/package/conf/vm/secrets/approle_ca_chain.pem"
    target: "{{ tmp_secrets_path }}"
    template: true
  fp_conf:
    file: "{{ repo_fp_common_conf_dir }}/session_registry_master_vm.conf" 
    target: "{{ config_path }}"
    template: true
```

далее к указанному блоку в distrib.yml можно обратиться в точке расширение используя конструкцию Jinja2:

```json
{
  /* ... */
  "run": {
    "ansible": [
      {
        "role": "{{ common_scripts_dir }}/copy",
        "group": "ssd-master",
        "parameters": {
          "file_dict": "{{ (copy_files | default(dict('')))}}"
        }
      }
    ]
  }
}
```

:::{attention}
Конструкция **default(dict(''))** позволяет избежать ошибок запуска при отсутствии секции `copy_files` в **distrib.yml**
:::

Также можно обратиться конкретным секциям родительской секции `copy_files`.

Пример:
```json
{
  /* ... */
  "run": {
    "ansible": [
      {
        "role": "{{ common_scripts_dir }}/copy",
        "group": "ssd-master",
        "parameters": {
          "file_list": [
            "{{ (copy_files.role_id | default('')) }}",
            "{{ (copy_files.wrapped_token | default('')) }}"
          ]
        }
      }
    ]
  }
}
```

#### Пример точки расширения для копирования файлов статики SynGX/Nginx после установки Kubernetes/Openshift

Пример возможной конфигурации точки расширения:

```json
{
  "pipeline_extensions": {
    "NGINX_AFTER_OPENSHIFT": {
      "description": "Копирование файлов статики SynGX/Nginx после установки Kubernetes/Оpenshift",
      "enable": true,
      "extend": {
        "after": [
          "OPENSHIFT_DEPLOY"
        ]
      },
      "failJobOnError": true,
      "parameters": {
        "ansible_default": true,
        "allowedSecrets": ["syngx_ssh_user"]
      },
      "run": {
        "ansible": {
          "group": "nginx",
          "role": "{{ pipeline_repo }}/resources/ru/mycompany/ansible_sources/bash_scripts/nginx-copy-static/ansible/roles/nginx-copy-static"
        }
      },
      "timeout": 500,
      "whenSelected": [
        {
          "or": [
            "OPENSHIFT_DEPLOY"
          ]
        }
      ],
      "withJobs": [
        "deploy"
      ]
    }
  }
}
```

Чтобы обновить фронт приложения после успешного развертывания в Kubernetes/Openshift,
необходимо задать роль копирования статики — указать группу хостов в параметре `group` в inventory:

```json
{
  "run": {
    "ansible": {
      "group": "nginx",
      "role": "{{ pipeline_repo }}/resources/ru/mycompany/ansible_sources/bash_scripts/nginx-copy-static/ansible/roles/nginx-copy-static"
    }
  }
}
```

Для того чтобы роль могла получить параметр `nginx_files` из дистрибутива, в конфигурации точки необходимо указать параметр `ansible_default`:

```json
{
  "parameters": {
    "ansible_default": true
  }
}
```

Секреты, разрешенные для установки, необходимо перечислить в параметре `allowedSecrets`:

```json
{
  "parameters": {
    "allowedSecrets": ["syngx_ssh_user"]
  }
}
```

Нужно указать место срабатывания модуля, не выбирая сценариев семейства `NGINX_DEPLOY` на Jenkins UI.
Например, "после этапа OPENSHIFT_DEPLOY":

```json
{
  "extend": {
    "after": [
      "OPENSHIFT_DEPLOY"
    ]
  }
}
```

Также требуется задать условие срабатывания — "если выбран stage OPENSHIFT_DEPLOY" используя параметр `"whenSelected"`:

```json
{
  "whenSelected": [
    {
      "or": [
        "OPENSHIFT_DEPLOY"
      ]
    }
  ]
}
```

Следует установить тайм-аут точки расширения в соответствии с ресурсами используемой инфраструктуры:

```json
{
  "timeout": 500
}
```

## 3.2. Дополнительный контекст исполнения, доступный в коде расширения

Для решения прикладных задач разработчиков механизм точек расширения предполагает передачу дополнительного контекста исполнения от Deploy Job.

Переменные для реализации механизма логирования:

```bash
# Переменная, содержащая флаг, указывающий на то, запущена ли Jenkins Job в режиме Debug (режим вывода подробной информации)
$DEBUG
# Переменная, содержащая ссылку на директорию, куда пользователь может сложить результаты работы точки расширения, которые впоследствии преобразуются в прикладной лог
$JENKINS_LOG_DIR
# Переменная, содержащая ссылку на файл, куда пользователь может отправить stdOut
$LOG_STDOUT
# Переменная, содержащая ссылку на файл, куда пользователь может отправить stdErr
$LOG_ERROR
```

Переменные для получения списка доступных секретов:

```bash
# Переменная содержит список доступных в точке расширения секретов
$ALLOWED_SECRETS_LIST
```

Общие:

```bash
# Переменная, содержащая ссылку на workspace Jenkins Job
$WORKSPACE
```

Контекст запуска точки расширения:

```bash
# Переменная, содержащая наименование запускаемой точки расширения
$EXTENSION_POINT_NAME

# Переменная, содержащая наименование места запуска точки расширения (связано с полем extend). 
# Например, если точка запускается с extend: {after: MIGRATION_FP_CONF}, то данная переменная будет содержать MIGRATION_FP_CONF
$PARENT_STAGE

# Переменная, содержащая наименование модификации запуска точки расширения (связано с полем extend: after / before / instead). 
# Например, если точка запускается с extend: {after: MIGRATION_FP_CONF}, то данная переменная будет содержать after
$PARENT_STAGE_MODE

# Переменная, содержащая статус выполнения родительского этапа (stage) точки расширения. По умолчанию значение равно пустой строке. 
# Статус будет иметь значение только для точек расширения с модом after (вне зависимости от того, была ли запущена точка из графического интерфейса или по условию whenSelected)
# Пример: если точка запускается с extend: {after: MIGRATION_FP_CONF}, то данная переменная будет содержать статус выполнения MIGRATION_FP_CONF (SUCCESS / FAILURE / SKIPPED)
$PARENT_STAGE_STATUS

# Переменная, содержащая выполненное условие запуска родительского этапа (stage) точки расширения (true / false).
# Может использоваться для связки условия выполнения родительского этапа (stage) и точки расширения путем проверки $PARENT_STAGE_CONDITION внутри кода точки расширения, например, если основной этап развертывания (stage) был пропущен по каким-то условиям. 
$PARENT_STAGE_CONDITION

# Переменная, в которой содержится название запущенного приложения (subsystem)
$CHOOSE_FP

# Переменная, содержащая выбранный сектор для запуска Jenkins job
$SECTOR

# Переменная, содержащая строку, в которой перечислены загруженные с помощью Maven дистрибутивы
# !Недоступна для использования до загрузки дистрибутивов
$DIST_LINKS

# Переменная, содержащая выбранный кластер(а) Kubernetes/OpenShift для запуска Jenkins job
$OSE_CLUSTERS

# Перемнные, содержащие значения из глобальной переменной контекста Jenkins - currentBuild
$CURRENT_BUILD_PROJECT_NAME - название Jenkins job
$CURRENT_BUILD_ABSOLUTE_URL - полный путь до сборки
$CURRENT_BUILD_ID - числовой идентификатор сборки
$CURRENT_BUILD_DISPLAY_NAME - отображаемое имя сборки
$CURRENT_BUILD_START_TIME_IN_MILLIS - время старта в миллисекундах
$CURRENT_BUILD_DURATION - длительность в миллисекундах
$CURRENT_BUILD_DURATION_STRING - строка с длительностью в человекочитаемом формате
$CURRENT_BUILD_RESULT - статус, с которым завершилась работа Jenkins job ("SUCCESS", "UNSTABLE", "FAILURE", "NOT_BUILT", "ABORTED")

# Переменная, содержащая путь до логов сборки в формате JSON, которые дополнительно обогащены контекстом исполнения Jenkins job
$ENRICHED_LOGS_DIR

# Переменная, содержащая информацию о пользователе, запустившем Jenkins job
$BUILD_USER

# Все перечисленные ниже переменные доступны для использования в точках расширения, помеченных маркером END_BUILD

# Переменная, содержая строку со всеми выполненными этапами (stages) Jenkins job, в формате: 
# stage: название этапа (stage) status: SUCCES/FAILURE/UNSTABLE error: текст ошибки (при наличии ошибки);
$STAGES

# Переменные, содержащие информацию о последнем этапе, завершенном со статусом FAILURE
# Если все этапы завершились успешно, то значения будут пустыми
$EXCEPTION_STAGE - название этапа
$EXCEPTION_STAGE_DESCRIPTION - описание этапа
$EXCEPTION_MESSAGE - текст ошибки

# Переменная, содержащая путь до используемого в сборке отчета, который будет отправлен на почту
# Если соответствующая функциональность для Jenkins job активирована
$EMAIL_REPORT_PATH
```

Использование переменных:

```json
{
  "run": {
    "ansible": [
      {
        "role": "{{common_scripts_dir}}/command",
        "parameters": {
          "command_list": [
            "echo $EXTENSION_POINT_NAME"
          ],
          "DEBUG": "$DEBUG"
        }
      }
    ]
  }
}
```

### 3.2.1 Пример использования переменных в качестве информационного сообщения в PostHook DOT-job

Ниже приведен пример использования переменных, доступных в контексте точек расширения, отмеченных маркером `END_BUILD`.
Эти переменные могут быть использованы для формирования информационных сообщений, которые отправляются, например, в сервисы уведомлений.

*Пример конфигурации точки расширения предполагает, что Jenkins job завершилась с ошибкой, и уведомление отправляется в сервис, который ожидает в запросе ключ `content` с текстом сообщения.
Приведенный пример команды является условным, и его окончательный вид зависит от требований конкретного сервиса уведомлений.*

```json
{
  "extend": {
    "instead": [
      "END_BUILD"
    ]
  },
  "run": {
    "ansible": [
      {
        "role": "{{common_scripts_dir}}/command",
        "parameters": {
          "command_list": [
            "curl -X POST url сервиса \\",
            "-H 'Content-Type: application/json' \\",
            "-d '{\"content\": \"$(echo 'этап \"$EXCEPTION_STAGE\" завершился с ошибкой:\n$EXCEPTION_MESSAGE\nПодсистема - $CHOSE_FP\nДлительность сборки: $CURRENT_BUILD_DURATION_STRING' | base64)\"}'"
          ]
        }
      }
    ]
  }
}
```

В зависимости от этапа сборки, который завершился с ошибкой, указанная команда создаст сообщение следующего формата:

```
этап "Загрузка дистрибутива приложения" завершился с ошибкой:
"< IP_ADDRESS >: Failed after 2 retries. Exeptions: 
    - < IP_ADDRESS >: Возникла ошибка при скачивании дистрибутива. 
    Убедитесь, что версия и другие параметры для скачивания указаны верно, а также верно указана учетная запись для скачивания и она имеет соответствующие права. 
    Ошибка при выполнении maven shell! Подробнее см. выше"
Подсистема - < DEVOPS_TEST >
Длительность сборки: 1 min 20 sec and counting
```

## 3.3. Работа с секретами в точке расширения (поле allowedSecrets)

:::{attention}
В точку расширения не передается сгенерированный пароль для расшифровки из файла **_passwords.conf_**.
:::

Обратиться к секрету из точки расширения можно используя специальный параметр `allowedSecrets`.

Для управления секретами, а также ограничения использования секретов в точке расширения, администратор в настройках
точки расширения, задает список секретов который будет передан в момент исполнения в окружения.

Пример:

```json
{
  "pipeline_extensions": {
    "EXAMPLE_ALLOWED_SECRETS": {
      /* ... */
      "allowedSecrets": [
        "EFS_DB_POSTGRE_ADMIN",
        "EFS_DB_POSTGRE_PASSWORD"
      ],
      "run": {
        "ansible": [
          {
            "role": "{{common_scripts_dir}}/command",
            "parameters": {
              "command_list": [
                "{{common_scripts_dir }}/my-script.sh --username $EFS_DB_POSTGRE_ADMIN --password $EFS_DB_POSTGRE_ADMIN --mode $UPLOAD"
              ],
              "UPLOAD": "stdin"
            }
          }
        ]
      }
    }
  }
}
```

В точку расширения можно передать секрет который заранее был определен в файле **
pipeline_vault.conf/environment_vault.conf**
:::{warning}
Начиная с версии 1.7.3 Platform V DevOps Tools (DOT) файл _passwords.conf признан устаревшим. Вместо него используйте файл
pipeline_vault.conf/environment_vault.conf, см. [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md).
:::

В точке расширения возможно обращение к секретам через переменные окружения.

Пример на Bash:

```bash
echo $EFS_DB_POSTGRE_ADMIN
```

Пример на Bash при использовании в шаблонизации:

```bash
{{ EFS_DB_POSTGRE_ADMIN }}
```

В Ansible к секретам можно обращаться через конструкции Jinja2:

```bash
{{ EFS_DB_POSTGRE_ADMIN }}
```

:::{attention}
В `allowedSecrets` и `parameters` необходимо соблюдать правила именования vars для корректной  обработки их в **Ansible**.
:::

### 3.3.1 Валидные имена переменных

| Валидное имя в `allowedSecrets` и `parameters` | Не валидное имя                                        |
|------------------------------------------------|--------------------------------------------------------|
| foo                                            | *foo, Ключевые слова Python, такие как async и lambda  |
| foo_env                                        | ключевые слова Ansible playbook, такие как environment |
| foo_port                                       | foo-port, foo port, foo.port                           |
| foo5, _foo                                     | 5foo, 12                                               |

## 3.4. Работа с точками расширения (модулями) в режиме DryRun

Для поддержания режима DryRun в точке расширения должен быть расширен контекст.
Текущие расширения контекста позволят, использовать точку расширения (модуль) как полноценный сценарий развертывания.

Пример точки расширения (модуля) как дополнительного сценария запуска `DB_UPDATE`:

```json
{
  "DB_UPDATE_UFSVER": {
    "enable": true,
    "description": "новый сценарий развертывания БД ",
    "extend": {
      "before": [
        "DB_UPDATE"
      ]
    },
    "withJobs": [
      "deploy"
    ],
    "failJobOnError": false,
    "timeout": 10,
    "visible": true,
    "allowedSecrets": [
      "EFS_DB_POSTGRE_ADMIN",
      "DB"
    ],
    "whenSelected": [],
    "run": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "echo 'Запуск alt. DB_UPDATE '"
            ]
          }
        }
      ]
    },
    "dryrun": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "echo 'Запуск alt. DB_UPDATE dryrun '"
            ]
          }
        }
      ]
    }
  }
}
```

В модуле задан параметр, который определяет место запуска точки расширения *DB_UPDATE_UFSVER* перед *DB_UPDATE*.

```json 
{
        "extend": {
          "before": [
            "DB_UPDATE"
          ]
        }
}
```

Параметр `"visible": true` определяет, что текущая точка `DB_UPDATE_UFSVER` будет отображена в UI и будет активироваться
только в том случае, если она была выбрана в UI перед запуском.

Помимо блока `run` в точки расширения объявлены блок `dryrun`. Они аналогичны блоку `run` и имеют ту же функциональность.
Главное отличие — это выполнение: блок `dryrun` не участвует в этапе развертывания, а исполняется только в режимах
DryRun.
В текущих блоках описывается альтернативный сценарий запуска точки расширения:

* скрипт, который не внесет изменения в среду эскплуатации;
* проверка сетевой доступности;
* анализ содержимого файла дистрибутива для выполнения основного сценария.
  Разработчик точки расширения (модуля), должен сам определить критерии, критичные для своего решения,
  сформировать проверки и тесты для минимизации рисков, которые могут возникнуть при сценарии развертывания и поместить
  их в
  сценарий `DryRun`.

:::{attention}
Если по каким-то причинам в точке расширения не объявлен блок `dryrun`, это не приведет к блокировке исполнения `run` (в режиме deploy).
Исполнение точки на этапе `dryrun` будет пропущено.
:::

### 3.4.1 Переопределение точками расширения (модуля) базового сценария CDJE

На этапах эксплуатации может возникнуть необходимость заменить базовый сценарий CDJE, настраивая его под себя.
Например, необходимо реализовать на собственном инструменте миграцию базы данных, при этом сохранив в UI имя базового
сценария.

```json
{
  "DB_UPDATE_UFSVER": {
    "enable": true,
    "description": "новый сценарий развертывания БД ",
    "extend": {
      "instead": [
        "DB_UPDATE"
      ]
    },
    "withJobs": [
      "deploy"
    ],
    "failJobOnError": false,
    "timeout": 10,
    "visible": false,
    "allowedSecrets": [
      "EFS_DB_POSTGRE_ADMIN",
      "DB"
    ],
    "whenSelected": [],
    "run": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "echo 'Запуск alt. DB_UPDATE '"
            ]
          }
        }
      ]
    },
    "dryrun": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "echo 'Запуск alt. DB_UPDATE dryrun '"
            ]
          }
        }
      ]
    }
  }
}
```

В модуле задан параметр, который определяет место запуска точки расширения *DB_UPDATE_UFSVER* вместо *DB_UPDATE*.

```json 
{
        "extend": {
          "instead": [
            "DB_UPDATE"
          ]
        }
}
```

Параметр `"visible": false` определяет, что текущая точка *DB_UPDATE_UFSVER* не будет отображена в UI.
Теперь при выборе DB_UPDATE в UI и запуске вместо *DB_UPDATE* будет запускаться точка расширения *DB_UPDATE_UFSVER*.

:::{attention}
С помощью такого подхода как разработчик приложения, так и администратор может построить любой сценарий. Сценарий с БД выбран как пример.
:::

### 3.4.2 Инкрементное переопределение точками расширения (модулями) базового сценария CDJE на этапах DryRun, Deploy

На этапах эксплуатации может возникнуть необходимость расширить сценарий `DryRun` заменить базовый сценарий CDJE в
режиме DryRun, кастомизируя его под себя.
Например, необходимо реализовать собственный скрипт проверки доступности БД или VM.

```json
{
  "VM_CHECK": {
    "enable": true,
    "description": "ping до test.my.host ",
    "extend": {
      "instead": [
        "VM_DEPLOY"
      ]
    },
    "withJobs": [
      "deploy"
    ],
    "failJobOnError": false,
    "timeout": 10,
    "visible": false,
    "whenSelected": [],
    "dryrun": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "ping test.my.host '"
            ]
          }
        }
      ]
    }
  }
}
```

Параметр `"visible": false` определяет что текущая точка *VM_CHECK* не будет отображена на UI.
В модуле задан параметр, который определяет место запуска точки расширения *VM_CHECK* вместо *VM_DEPLOY*, но не объявлен
блок `run`.

```json 
{
        "extend": {
          "instead": [
            "VM_DEPLOY"
          ]
        }
}
```

Так как объявлен один блок `dryrun`, то замена точкой расширения сценария `VM_DEPLOY` произойдет только в
режиме `DryRun`.
В режиме Deploy будет выполнен базовый сценария `VM_DEPLOY`.

### 3.4.3 Формирование артефакта

Модуль позволяет сохранять в Jenkins build artifacts промежуточные логи, а также артефакты, созданные скриптом.
Данная функциональность поддерживается точкой расширения на базе Ansible, ролью `command`.

Необходимо задать параметр `"jenkinsArtifacts": true`.

STDOUT команд, описанные в `command_list`, сохранятся безусловно.

Чтобы сохранить дополнительный файл (артефакт), необходимо его разместить в специальной директории `$ARTIFACTS_DIR`.

`$ARTIFACTS_DIR` — это переменная окружения, которая доступна при вызове скриптов.

```bash
# копирование файла в хранилище артефактов 
cp my_files.data $ARTIFACTS_DIR/ 

# передача пути в custom утилиты 
LIQUIBASE_LOG_FILE="$ARTIFACTS_DIR/liq_$(date +%s%3N).log"
liquibase --log-level=debug --log-file="$LIQUIBASE_LOG_FILE" update
```

### 3.4.4 Настройка стратегии развертывания

По умолчанию Ansible запускает каждую задачу на всех хостах с выбранной *role* перед запуском следующей задачи на любом хосте,
используя 5 *forks*. При необходимости изменения этого поведения по умолчанию можете использовать функцию стратегии,
изменить количество *forks* или применить одно из нескольких ключевых слов, таких как *serial*.

:::{attention}
Все parameters необходимо задавать в блоке модуля, так как они глобальны на весь вызов модуля.
:::

#### Выбор стратегии

Поведение по умолчанию — это линейная стратегия.
Ansible предлагает другие стратегии, включая стратегию debug (подробнее об этом в документации Ansible) и free стратегию, которая позволяет каждому хосту
работать до конца *role*, с максимально возможной скоростью.

В parameters модуля задать `"strategy": "free|debug|linear"`:

```json
{
  "parameters": {
    "strategy": "free"
  }
}
```

#### Увеличение количества forks

При наличии высокопроизводительного *jenkins slave* и доступных вычислительных мощностей, возможно увеличение количества выполняемых задач в параллели:

```json
{
  "parameters": {
    "forks": 5
  }
}
```

По умолчанию количество *forks=5*.

:::{attention}
Параметр является тонкой настройкой Ansible, которая может привести как к ускорению выполнения модуля, так и к его замедлению. Перед использованием ознакомьтесь с документацией Ansible.
:::

#### Настройка размера блока хостов с помощью serial

По умолчанию Ansible будет выполнять задачи параллельно на всех хостах.
Для ограничения числа одновременно обрабатываемых хостов (например, во время текущего обновления) используйте ключевое слово `serial`, указав количество хостов, которыми Ansible должен управлять одновременно.

```json
{
  "parameters": {
    "serial": [3]
  }
}
```

Если имеется 8 хостов и задан `"serial": [3]`, то Ansible разделит 8 хостов на равные части по три хоста.
Блоки хостов:
- первые 3 хоста;
- следующие 3 хоста;
- и остающиеся 2.

Выполнять задачи он будет в рамках блока. Сначала выполнятся все задачи в первом блоке, а только потом произойдет переход на следующий блок.

Поле `"serial"` может содержать процентное соотношение для настройки разбиения хостов по блокам. Так, при записи "50%" Ansible условно разделит список хостов на два блока:

```json
{
  "parameters": {
    "serial": ["50%"]
  }
}
``` 

Пример настройки разбиения для пяти блоков с разным процентным соотношением:

```json
{
  "parameters": {
    "serial": ["50%","3","10%","1"]
  }
}
```

Пример Модуля:

```json
{
  "VM_CHECK": {
    "enable": true,
    "description": "ping до db.my.host ",
    "extend": {
      "instead": [
        "VM_DEPLOY"
      ]
    },
    "withJobs": [
      "deploy"
    ],
    "failJobOnError": false,
    "timeout": 100,
    "visible": false,
    "parameters": {
      "forks": 1, 
      "strategy": "free", 
      "serial": ["50%"],
      "group": "vm_nginx:sowa:kafka"
    },
    "whenSelected": [],
    "dryrun": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "ping db.my.host -c 2'"
            ]
          }
        }
      ]
    }
  }
}
```

#### Опциональные параметры

В глобальном блоке `parameters` есть зарезервированные параметры:
* `ansible_default` — параметр обеспечивает подгрузку контекста в модулях для обратной совместимости с ролями
  из репозитория скриптов. Например, если потребуется использование роли "Liqubase" и ее запуск через точки:
  ```json
    {
      "DB_UPDATE_WITH_CHECK": {
        "enable": true,
        "description": "ping до db.my.host ",
        "extend": {
          "instead": [
            "DB_UPDATE"
          ]
        },
        "withJobs": [
          "deploy"
        ],
        "failJobOnError": false,
        "timeout": 100,
        "visible": false,
        "parameters": {
          "ansible_default": true,
          "group": "local"
        },
        "whenSelected": [],
        "run": {
          "ansible": [
            {
              "role": "{{common_scripts_dir}}/liquibase-sql-update"
            },
            {
              "role": "{{common_scripts_dir}}/command",
              "parameters": {
                "command_list": [
                  "python3 checkDB.py'"
                ]
              }
            }
          ]
        }
      }
    }
  ```
  :::{attention}
  Если при разработке собственных ролей в контексте Ansible потребуются параметры из common.conf.yaml, то параметр `ansible_default` их добавит.
  :::

* `ansible_python_interpreter` — активация поиска интерпретатора Python на хосте для роли "Command".
  Так как Python может быть установлен на Jenkins Slave некорректно или их может быть несколько, Ansible найдет Python 
  и через переменную `$python_host` в Shell к ней можно будет обратиться. Подробнее о `discovered_interpreter_python` можно прочитать в [документации по Interpreter Discovery](https://docs.ansible.com/ansible/latest/reference_appendices/interpreter_discovery.html).

  ```json
    {
      "DB_UPDATE_WITH_CHECK": {
        "enable": true,
        "description": "ping до db.my.host ",
        "extend": {
          "instead": [
            "DB_UPDATE"
          ]
        },
        "withJobs": [
          "deploy"
        ],
        "failJobOnError": false,
        "timeout": 100,
        "visible": false,
        "parameters": {
          "ansible_default": true,
          "group": "local"
        },
        "whenSelected": [],
        "run": {
          "ansible": [
            {
              "role": "{{common_scripts_dir}}/liquibase-sql-update"
            },
            {
              "role": "{{common_scripts_dir}}/command",
              "parameters": {
                "ansible_python_interpreter": true,
                "command_list": [
                  "$python_host checkDB.py'"
                ]
              }
            }
          ]
        }
      }
    }
  ```

:::{attention}
При использовании Python-скриптов, необходимо разрабатывать их с поддержкой как Python2, так и Python3.
:::

#### Использование параметров Platform V DevOps Tools (DOT) в роли "Common"

Обращения к параметрам дистрибутива в subsystem.json реализуется через служебную переменную `fpConfig`.
Обращение к параметрам запуска Jenkins job реализуется через служебную переменную `jobParams`.

Пример объявления переменных в subsystem.json:

```json
{
  "DEVOPS_TEST_FP": {
    "nexus_repo": "<...>",
    "groupId": "<...>",
    "sectorId": "CORE",
    "fpType": "bts",
    "fpi_name": "devops_test_fp",
    "fpi_name_ose": "test-fp",
    "artifactId": "<...>",
    "versionFilter": "D-01",
    "smsInitPhoneList": [
      "8-800-123"
    ],
    "smsPhoneList": [
      "10",
      "9"
    ],
    "smsPlaybooks": [
      "TEST_GROOVY_EXT_POINT"
    ],
    "at": {
      "srcRepo": "<...>",
      "artifactId": "<...>"
    }
  }
}
```

Теперь при объявлении точки воспользуемся `fpConfig`:

```json
    {
  /* ..., */
  //  объявленный блок 
  "IFT": {
    "any_params": "мой параметр в env.json"
  },
  /* ... */
  "pipeline_extensions": {
    "DB_UPDATE_WITH_CHECK": {
      "enable": true,
      "description": "Описание точки",
      "extend": {
        "instead": [
          "DB_UPDATE"
        ]
      },
      "withJobs": [
        "deploy"
      ],
      "failJobOnError": false,
      "timeout": 100,
      "visible": false,
      "parameters": {
        "ansible_default": true,
        "group": "local"
      },
      "whenSelected": [],
      "run": {
        "ansible": [
          {
            "role": "{{common_scripts_dir}}/command",
            "parameters": {
              "SMS_URL": "{{ sms_url }}",
              "SMS_INIT_PHONE_LIST": "{{ fpConfig.smsInitPhoneList | join (',') }}",
              "SMS_PHONE_LIST": "{{ fpConfig.smsPhoneList | join (',') }}",
              "SMS_PLAYBOOK": "{{ fpConfig.smsPlaybooks | join (',') }}",
              "CHOOSE_FP": "{{ jobParams.chooseFP}} ",
              "PARAMS_WITH_ENV_JSON": "{{any_params}}",
              "command_list": [
                "echo $SMS_PLAYBOOK ...."
              ]
            }
          }
        ]
      }
    }
  }
}
  ```

Объявленные переменные передаются непосредственно в окружение sh/bash и к ним можно обратиться через стандартный механизм
окружения.

:::{attention}
Имена параметров должны быть валидны Bash. Не используйте математические знаки, специальные символы, знаки
препинания и т.д.
:::

Сложные типы данных лучше преобразовывать в простые. В большинстве случаев переменные окружения представляют собой строки.
Например, `"SMS_PHONE_LIST": "{{ fpConfig.smsPhoneList | join (',') }}"` в subsystem.json является массивом строк.
При помощи Jinja2 массив `["10","9"]` преобразуется в строку `"10,9"`.

При обращении к параметру, объявленному непосредственно в файле environment.json, файл будет шаблонизировать сам себя:
`"PARAMS_WITH_ENV_JSON": "{{any_params}}",` где `any_params` — параметр в блоке `IFT`.

## 3.5. Определение аргументов запуска Ansible в модулях

Для более гибкой настройки режима работы роли и вывода, добавлена возможность определять аргументы запуска Ansible в параметрах модуля.

:::{attention}
Аргументы запуска Ansible не являются параметрами запуска роли.
:::

Режимы `run`, `dryrun` или `precheck` в модуле настраиваются с параметром `ansibleArgs`, где передается список аргументов для запуска команды `ansible-playbook`, например:

```json
{
  "pipeline_extensions": {
    "SOME_MODULE": {
      "run": {
        "ansible": {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "cp src dst"
            ]
          }
        }
      },
      "dryrun": {
        "ansibleArgs": [
          "--diff",
          "--check"
        ],
        "ansible": {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "ls -al"
            ]
          }
        }
      }
    }
  }
}
```

В данном примере при запуске модуля в режиме `run` к аргументам `ansible-playbook` будет добавлен `--diff --check` -> `ansible-playbook --diff --check ...`.

## 3.6. Работа с точками расширения (модулями) в режиме Rollback

Для поддержания режима Rollback в точке расширения должен быть расширен контекст.
Текущие расширения контекста позволят использовать точку расширения (модуль) в сценарии восстановления предыдущего состояния.

В каждой точке расширения (модуле) может быть предусмотрена функция сохранения данных о его работе во временном хранилище.
Для каждой точки расширения создается отдельная директория в момент ее запуска.

Точка расширения (модуль) может записывать служебную и отладочную информацию, доступную для других модулей или для самого 
модуля в случае необходимости отката. Для упрощения процесса восстановления предусмотрена возможность сохранения 
предыдущей версии модуля в директории со временным хранилищем файлов, доступна к которой 
осуществляется через переменную окружения `$ROLLBACK_STORAGE`, или через параметр `extraParams.ROLLBACK_STORAGE`.

Если разработчик не предусмотрел функцию автоматического отката, то в случае возникновения ошибок откат модуля не будет
выполнен, что приведет к завершению отката/развертывания с ошибкой.


Активация режима, сохранения состояния стенда и временного хранилища `$ROLLBACK_STORAGE` 
осуществляется параметром `envRollback` в environment.json. 

### 3.6.1 Rollback откат в автоматическом режиме (возврат стенда к предыдущему рабочему состоянию)

При неудачном развертывании других компонентов (не данной точки расширения) в рамках одного процесса необходимо 
использовать секцию `rollback` для возврата стенда к предыдущему рабочему состоянию. 
Автоматический откат осуществляется только при выборе соответствующих этапов `AUTO_ROLLBACK_*` для автоматического отката.

Подробнее об этом написано в разделах: 
- [Механизм автоматического отката развертывания Wildfly](../CDJE-deployment/CDJE-wildfly.md#механизм-автоматического-отката-развертывания-wildfly);
- [Механизм автоматического отката установки в OpenShift](../CDJE-deployment/CDJE-deploy-to-k8s/R1.2-K8s-deployment-auto-rolback.md);
- [Механизм автоматического отката развертывания WAS/VM](../CDJE-deployment/CDJE-WAS/VM-WAS-auto-rollback.md).

Пример описания точки расширения с секций `rollback`:

```json
   {
  "run": {
    "ansible": [
      {
        "role": "{{common_scripts_dir}}/command",
        "parameters": {
          "command_list": [
            "liquibase *** setTag v1.0",         
            "liquibase *** update",
            "echo ‘v1.0’ > $ROLLBACK_STORAGE/setTag.txt"
          ]
        }
      }
    ]
  },
  "rollback": {
    "ansible": [
      {
        "role": "{{common_scripts_dir}}/command",
        "parameters": {
          "command_list": [
            "TAG=`cat $ROLLBACK_STORAGE/setTag.txt`",
            "liquibase *** rollback $TAG"
          ]
        }
      }
    ]
  }
}
```

### 3.6.2 Instant-rollback откат в автоматическом режиме

В случае неуспешной работы секции `run` в автоматическом режиме (всегда, если у модуля заполнена секция `instant-rollback`), 
выполнится откат к предыдущей версии без потери контекста исполнения.

Пример точки расширения (модуля) как самостоятельного сценария запуска:

```json
{
  "DB_UPDATE_UFSVER": {
    "enable": true,
    "description": "новый сценарий развертывания БД ",
    "extend": {
      "instead": [
        "START_DEPLOY"
      ]
    },
    "withJobs": [
      "deploy"
    ],
    "failJobOnError": false,
    "timeout": 10,
    "visible": true,
    "whenSelected": [],
    "run": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "echo 'Запуск основного шага (развертывания приложения)'"
            ]
          }
        }
      ]
    },
    "instant-rollback": {
      "ansible": [
        {
          "role": "{{common_scripts_dir}}/command",
          "parameters": {
            "command_list": [
              "echo 'Запуск шага откат в автоматическом режиме'"
            ]
          }
        }
      ]
    }
  }
}
```

## 3.7 Использование цветовых ANSI-кодов в логах

Логирование поддерживает цветовое выделение с помощью ANSI-кодов. Это позволяет выделить важные сообщения разным цветом, что повышает читаемость и ускоряет анализ.

**Принцип работы**: с помощью специальных управляющих последовательностей `\033<код_цвета>m` изменяется цвет текста, после чего оригинальный цвет восстанавливается `\033[0m`.

| Цвет        | Код        |
| ----------- | ---------- |
| Красный     | `\033[31m` |
| Зеленый     | `\033[32m` | 
| Желтый      | `\033[33m` | 
| Синий       | `\033[34m` | 
| Пурпурный   | `\033[35m` | 
| Голубой     | `\033[36m` | 
| Белый       | `\033[37m` | 
| Сброс цвета | `\033[0m`  | 

**Пример использования**:

```
"echo -e "\033[31mError\033[0m: произошла ошибка"",
"echo -e "\033[34mINFO\033[0m: выполнено успешно""
```

**Результат выполнения**:

- Слово `Error` выводится красным цветом;
- Слово `INFO` выводится синим цветом.
