# Развертывание приложения на VM (ANY_APPS)

Данный механизм позволяет доставить на среду исполнения (виртуальную машину VM или сервер) цифровой артефакт приложения,
конфигурационные файлы, секреты, сертификаты, а также выполнить скрипты инициализации и управления инсталлируемого
приложения.  
Текущая механика реализована на базе Ansible. Взаимодействие со средой исполнения осуществляется через протокол SSH.

## Пререквизиты

Для успешного применения `ANY_APPS` на хосте исполнения (Jenkins Slave) должен быть установлен Ansible версии не ниже
2.9.14 с интерпретатором python3. На среде исполнения (VM) должен быть установлен Python 3 версии не ниже 3.6.

:::{attention}
:title: Проблема, возникающая при развертывании на VM

Нестандартный путь инсталляции Python. Для этого рекомендуется в файле **inventory** индивидуально задать на группу или хост
путь до интерпретатора, используя переменную `ansible_python_interpreter`:

```ini
[vm_devops_test_fp_core]
< IP_ADDRESS > ansible_user="{{ DMGR_SSH_USER }}" ansible_ssh_private_key_file="{{ wasadmin_ssh_cred }}" dmgr_profile_name_custom="AppSrv01" ansible_python_interpreter="/opt/python"
```

:::

У пользователя, который выполняет доставку артефактов на среду исполнения (VM), должны быть права на чтение, запись и
исполнение в директории `/tmp`. Также должна быть настроена корректная маска прав на создаваемые объекты и директории,
во избежание проблем с доступом пользователя в созданную им директорию.

Существует опциональная возможность задавать имя подкаталога в директории `/tmp`.
Для этого необходимо задать значение переменной `any_apps_tmp_dir` в файле **inventory**:

```ini
any_apps_tmp_dir="/usr/tmp/dot_scripts"
```

или в файле **common.conf.yml**:

```yaml
any_apps_tmp_dir: "/usr/tmp/dot_scripts"
```

### Полный перечень параметров, доступных для переопределения в inventory

Основные параметры в файле **inventory**:

| Параметр                     | Описание                                                                       |
| ---------------------------- | ------------------------------------------------------------------------------ |
| `wf_path: "/usr/WF/WF_PPRB"` | Домашняя директория WildFly                                                    |
| `jboss_cli_args`             | Дополнительные аргументы WildFly (в дополнение к тем, что уже есть в скриптах) |
| `was_timeout_lock`           | Время ожидания лок-файла                                                       |
| `any_apps_tmp_dir`           | Директория артефактов                                                          |
| `vm_scripts_status_interval` | Интервал проверки статуса выполнения скриптов                                  |
| `vm_scripts_timeout`         | Общий тайм-аут выполнения скриптов                                             |
| `vm_log_analyzes_pattern`    | Команда поиска ключевых слов в логах                                           |
| `log_head`                   | Количество строк в начале вывода скриптов                                      |
| `log_tail`                   | Количество строк в конце вывода скриптов                                       |

Кастомные тайм-ауты для скриптов `start`, `stop`, `deploy`, `status`, `service`:
- custom_vm_start_timeout
- custom_vm_stop_timeout
- custom_vm_status_timeout
- custom_vm_service_timeout
- custom_vm_deploy_timeout

## Описание требований к Дистрибутиву

Минимальным требованием для установки дистрибутива на VM является наличие в используемом дистрибутиве файла **distrib.yml**, в котором объявлен блок `any_apps`:

```yaml
# Переменная директории
"target_path": [ "{{ wf_path }}/secrets/", "0700" ]

# Текущий блок определяет сценарий развертывания и декларативно описывает шаги установки
# Аналог блока приложения для установки на OpenShift/Kubernetes

any_apps:
  # Необходимо перечислить все используемые deploymentUnit
  # Установка модуля 1 на хосты группы по умолчанию vm_wf_default_group
  devops_module_1:
    # Опциональные блоки
    # deployment_unit_var: "bh_needs_modules"         # переменная, определяющая deployment_unit в шаблонизации
    # deploymentUnit: devops-modules                  # равен ключу из any_apps
    # deploy_group: vm_* default: vm_wf_default_group      
    # config_fp_name: devops-modules.conf             # <deploymentUnit>.conf позволяет использовать дополнительные параметры

    # Обязательный блок для deploymentUnit, содержит сценарий установки
    copy_files:
      - file: "{{ distr_unpack_dir }}/package/conf/templates/role_id.j2"
        target:
          - "{{ wf_path }}/conf/"
          - "0640"
        template: true
      - file: "{{ distr_unpack_dir }}/package/conf/templates/wrapped_token.j2"
        target: "{{ target_path }}"
        template: true
      - file: "{{ distr_unpack_dir }}/package/conf/templates/ca_certs.j2"
        target: "{{ target_path }}"
        template: true
    deploy:
      commands:
        stop: "{{ distr_unpack_dir }}/package/conf/scripts/stop.sh"
            deploy: "{{ distr_unpack_dir }}/package/conf/scripts/install.sh -m devops_test_fp_1.ear"
            startup: "{{ distr_unpack_dir }}/package/conf/scripts/start.sh"
            status: "{{ distr_unpack_dir }}/package/conf/scripts/healthcheck.sh"
            devops_module_1:
      # Установка модуля 2 на хосты группы vm_module_2
      devops_module_2:
        deploy_group: vm_module_2
        deploy:
          commands:
            stop: "{{ distr_unpack_dir }}/package/conf/scripts/stop.sh"
            deploy: "{{ distr_unpack_dir }}/package/conf/scripts/install.sh -m devops_test_fp_2.ear"
            startup: "{{ distr_unpack_dir }}/package/conf/scripts/start.sh"
            status: "{{ distr_unpack_dir }}/package/conf/scripts/healthcheck.sh"

      # Опциональный блок, позволяет расширить сценарий развертывания, выполнив команду на удаленном сервере
      services:
        # deploy_group: vm_bh_needs_modules         # имя deploymentUnit с заменой '-' на '_'
        init_demon: "{{ distr_unpack_dir }}/package/conf/scripts/create_service_systemd_script.sh" 
   ```

Текущий блок `any_apps` описывает сценарий развертывания двух единиц `devops_module_1`, `devops_module_2`:
- Модуль `devops_module_1` не содержит параметр `deploy_group`, поэтому будет развернут в группу хостов по умолчанию — `vm_wf_default_group`.
- Модуль `devops_module_2` будет развернут на группу хостов `vm_module_2`.

Каждый модуль содержит обязательный блок `deploy.commands`. Текущий блок содержит типовые команды `stop`, `start`, `deploy`.
В файле **environment.json** необходимо указать сценарий (playbook) для VM. Чтобы настройка не потерялась
при миграции **common** на новый пайплайн, необходимо определить сценарий в секции среды в
блоке `playbook_fpi`.

Для каждой команды `stop`, `start`, `deploy` определен свой сценарий — `VM_STOP`, `VM_START`, `VM_DEPLOY`
соответственно.

Команда `status` опциональная и будет вызвана автоматически по завершению любого из сценариев: `VM_STOP`, `VM_START`, `VM_DEPLOY`.

Артефакты из дистрибутива при выбранном сценарии *`VM_DEPLOY`* автоматически передаются на среду исполнения (VM),
во временную директорию. Далее скрипт в команде `deploy` выполняет миграцию файлов на хосте в рабочее пространство.

:::{attention}
Каждая команда индивидуально для своих модулей и особенностей среды исполнения реализует скрипты развертывания,
остановки и запуска приложения. Рекомендуется хранить данные скрипты в дистрибутиве в директории `package/conf/scripts`.
:::

Для обращения к скриптам используется типизированный плейсхолдер `{{ distr_unpack_dir }}`, который позволяет механике
`any_apps` определить место в пространстве Jenkins job, где находится распаковочный дистрибутив.

:::{warning}
Данный плейсхолдер выступает как "синтаксический сахар", позволяющий защитить механику от последующих изменений пути
разархивированного дистрибутива в новых версиях компонента Deploy tools (CDJE).
:::

Список типизированных плейсхолдеров для использования в механике `any_apps`:

| Плейсхолдер                | Описание                                                                             |
| -------------------------- | ------------------------------------------------------------------------------------ |
| `{{ pwd }}`                | Путь к workspace в контексте запуска Jenkins job                                     |
| `{{ distr_unpack_dir }}`   | Путь к распакованному дистрибутиву компонента                                        |
| `{{ common_scripts_dir }}` | Путь к ролям Ansible из репозитория скриптов Ansible (поставляется совместно с CDJE) |

:::{attention}
Не используйте собственные плейсхолдеры для этих целей.
:::

### Структура дистрибутива

```
JENKINS-REPO-CONFIG
└─package
   ├─bh
   │  ├───bh-needs-module.war
   │  ├───devops_test_fp_1.ear
   │  ├───devops_test_fp_2.ear
   │  └───flyway-commandline-8.5.0.zip
   ├─conf
   │  ├───config
   │  ├───data
   │  ├───eag
   │  ├───fts
   │  ├───global
   │  ├───iag
   │  ├───includes
   │  ├───inventory
   │  ├───limits
   │  ├───mq
   │  ├───openshift
   │  ├───scripts
   │  │    ├───create_service_systemd_script.sh
   │  │    ├───healthcheck.sh
   │  │    ├───install.sh
   │  │    ├───start.sh
   │  │    └───stop.sh
   │  ├───templates
   │  ├───custom_property.yml
   │  ├───distrib.yml
   │  ├───locations_ii.conf.j2
   │  ├───locations.conf.j2
   │  └───versions.conf
   ├─db
   └─pl
```

### Пример скрипта install.sh

```bash
#!/bin/bash

export COMMOND='None'
export VALIDATE=0
export UPLOAD_STATUS='error.status'

writeLog(){
echo -e "\n $1 \n " >> /dev/stdout
}

writeLogError(){
echo -e "\n $1 \n" >> /dev/stderr
echo "1" > $UPLOAD_STATUS
}

rm -f "$UPLOAD_STATUS"

# Создание окружения
mkdir -p "{{ app_path }}" && chmod 750 "{{ app_path }}"
mkdir -p "{{ config_path }}" && chmod 750 "{{ config_path }}"
mkdir -p "{{ logs_path }}" && chmod 750 "{{ logs_path }}"
mkdir -p "{{ dumps_path }}" && chmod 750 "{{ dumps_path }}"
mkdir -p "{{ docs_path }}" && chmod 750 "{{ docs_path }}"
mkdir -p "{{ tmp_path }}" && chmod 750 "{{ tmp_path }}"
mkdir -p "{{ tmp_secrets_path }}" && chmod 750 "{{ tmp_secrets_path }}"


# Реализация возможности передачи параметров в скрипт ./install.sh -m $PARAMS
while [[ "$#" -gt 0 ]]; do
case $1 in
  -d|--deployment_unit) DEPLOYMENT_UNIT="$2"; shift ;;
  -m| --module ) MODULE="$2"; shift ;;
  *)
  esac
shift
done


if [[  -z $DEPLOYMENT_UNIT ]]; then
    echo "deployment unit не был определен, будет установлен default: {{ fp_entry }}"
    DEPLOYMENT_UNIT={{ fp_entry }}
fi

{% if custom_vm_script is defined %}
{{ custom_vm_script_deploy }}
{% else %}



deploy(){
{{ application_stop_command }} || writeLogError 'Ошибка остановки сервиса'
cp $MODULE "{{ app_path }}"
{{ application_startup_command }} || writeLogError 'Ошибка запуска сервиса'
}


deploy


if [ -f "$UPLOAD_STATUS" ]; then
writeLogError "Ошибка исполнения скрипта $COMMOND"
rm -f "$UPLOAD_STATUS"
exit 1
else
writeLog "скрипт $COMMOND выполнен"
exit 0
fi

{% endif %}
```

### Пример скрипта start.sh

```bash
#!/bin/bash

export COMMOND='None'
export UPLOAD_STATUS='error.status'

writeLog(){
    echo -e "\n $1 \n " >> /dev/stdout
}

writeLogError(){
   echo -e "\n $1 \n" >> /dev/stderr
   echo "1" > $UPLOAD_STATUS
}

rm -f "$UPLOAD_STATUS"

# Реализация возможности передачи параметров в скрипт ./install.sh -m $PARAMS
while [[ "$#" -gt 0 ]]; do
    case $1 in
        -d|--deployment_unit) DEPLOYMENT_UNIT="$2"; shift ;;
        *)
    esac
    shift
done

if [[  -z $DEPLOYMENT_UNIT ]]; then
    echo "deployment unit не был определен, будет установлен default: {{ fp_entry }}"
    DEPLOYMENT_UNIT={{ fp_entry }}
fi

{% if custom_vm_script is defined %}
{{ custom_vm_script_startup }}
{% else %}



{{ application_startup_command }} || writeLogError 'Ошибка запуска сервиса'


if [ -f "$UPLOAD_STATUS" ]; then
    writeLogError "Ошибка исполнения скрипта $COMMOND"
    rm -f "$UPLOAD_STATUS"
    exit 1
else
   writeLog "скрипт $COMMOND выполнен"
   exit 0
fi

{% endif %}
```

### Пример скрипта stop.sh

```bash
#!/bin/bash

export UPLOAD_STATUS='error.status'

writeLog(){
    echo -e "\n $1 \n " >> /dev/stdout
}

writeLogError(){
   echo -e "\n $1 \n" >> /dev/stderr
   echo "1" > $UPLOAD_STATUS
}

rm -f "$UPLOAD_STATUS"

# Реализация возможности передачи параметров в скрипт ./install.sh -m $PARAMS
while [[ "$#" -gt 0 ]]; do
    case $1 in
        -d|--deployment_unit) DEPLOYMENT_UNIT="$2"; shift ;;
        *)
    esac
    shift
done

if [[  -z $DEPLOYMENT_UNIT ]]; then
    echo "deployment unit не был определен, будет установлен default: {{ fp_entry }}"
    DEPLOYMENT_UNIT={{ fp_entry }}
fi

{% if custom_vm_script is defined %}
{{ custom_vm_script_stop }}
{% else %}


{{ application_stop_command }} || writeLogError 'Ошибка остановки сервиса'


if [ -f "$UPLOAD_STATUS" ]; then
    writeLogError "Ошибка исполнения скрипта $COMMOND"
    rm -f "$UPLOAD_STATUS"
    exit 1
else
   writeLog "скрипт $COMMOND выполнен"
   exit 0
fi

{% endif %}
```

### Пример скрипта healthcheck.sh

```bash
#!/bin/bash

export UPLOAD_STATUS='error.status'

writeLog(){
    echo -e "\n $1 \n " >> /dev/stdout
}

writeLogError(){
   echo -e "\n $1 \n" >> /dev/stderr
   echo "1" > $UPLOAD_STATUS
}

rm -f "$UPLOAD_STATUS"

# Реализация возможности передачи параметров в скрипт ./install.sh -m $PARAMS
while [[ "$#" -gt 0 ]]; do
    case $1 in
        -d|--deployment_unit) DEPLOYMENT_UNIT="$2"; shift ;;
        *)
    esac
    shift
done

if [[  -z $DEPLOYMENT_UNIT ]]; then
    echo "deployment unit не был определен, будет установлен default: {{ fp_entry }}"
    DEPLOYMENT_UNIT={{ fp_entry }}
fi

{% if custom_vm_script is defined %}
{{ custom_vm_script_healthcheck}}
{% else %}

status (){
  {% if application_status_command is defined %}
     {{ application_status_command }} || writeLogError 'Статус не проверен'
  {% else %}
    writeLog "Skip check status"
  {% endif %}
}

status


if [ -f "$UPLOAD_STATUS" ]; then
    writeLogError "Ошибка исполнения скрипта $COMMOND"
    rm -f "$UPLOAD_STATUS"
    exit 1
else
   writeLog "скрипт $COMMOND выполнен"
   exit 0
fi

{% endif %}
```

`application_status_command`, `application_stop_command`, `application_startup_command` — это типовые команды, которые
необходимо выполнить в сценариях `stop`, `start`, `status`. Данные команды рекомендуется объявить в дистрибутиве в файле **custom_property.conf.yaml**.

```yaml
application_status_command: "systemctl status $DEPLOYMENT_UNIT.service"
application_stop_command: "systemctl stop $DEPLOYMENT_UNIT.service"
application_startup_command: "systemctl startup $DEPLOYMENT_UNIT.service"
```

:::{warning}
Текущий пример предполагает, что на VM заведен демон для каждого модуля с именем из `deploymentUnit`.
:::

Текущий пример демонстрирует типовое решение. Возможно его изменить и в своих дистрибутивах использовать один скрипт для всех сценариев `start`, `stop`, `deploy`, осуществив его параметризацию. При необходимости для каждого модуля также допускается разработка собственных скриптов.

## VM_SERVICE

Текущий сценарий предназначен для запуска скриптов в неосновном сценарии развертывания: подготовка окружения, удаление лог-файлов и т.д

Исполнение таких скриптов может быть ограничено правами пользователя, что потенциально ограничивает функциональность текущих механизмов.

```yaml
    any_apps:
      ...
      # Опциональный блок, позволяет расширить сценарий развертывания, выполнив команду на удаленном сервере
      services:
        copy_files:
            - file: "{{ distr_unpack_dir }}/package/conf/fp.j2"
              target: "{{ target_path }}"
              template: true
                - file: "{{ distr_unpack_dir }}/package/conf/service.conf"
                  target: "{{ target_path }}"
        deploy_group: vm_service         # имя deploymentUnit с заменой '-' на '_'
        init_demon: "{{ distr_unpack_dir }}/package/conf/scripts/create_service_systemd_script.sh"
        clean_log: "{{ distr_unpack_dir }}/package/conf/scripts/clean_script.sh"
```

Текущий блок `service` объявляет два скрипта `init_demon` и `clean_log`. Их активацию и исполнение администратор
настраивает самостоятельно в файле **environment.json**.

Активация скрипта `init_demon`:

```json
{
  /* ... */
  "playbooks_fpi": {
    /* ... */
    "VM_SERVICE_INIT_DEMON": {
      "id": 14
      //Уникальный ID в секции playbooks_fpi
    }
  },
  /* ... */
},
/* ... */
}
``` 

В такой конфигурации при выборе сценария `VM_SERVICE` в Jenkins UI отработает блок `copy_files` и скрипт `init_demon`.

Активация скрипта  `init_demon`, `clean_log`:

```json
{
  /* ... */
  "playbooks_fpi": {
    /* ... */
    "VM_SERVICE": {
      "id": 14
      //Уникальный ID в секции playbooks_fpi
      "args": {
        "services": [
          "init_demon,clean_log"
        ]
      }
    },
    /* ... */
  },
  /* ... */
}
``` 

:::{important}
Сценарий `VM_SERVICE` всегда один. Текущий подход не предполагает механизм расширения готовых сценариев CDJE. Более
универсальный подход может быть реализован точками расширения, подробнее можно прочитать в [инструкции по настройке точек расширения](../../CDJE-pipeline-extension-points/index.md).
:::

## VM_SERVICE для обновления role_id, wrapped_token на среде исполнения

```yaml
any_apps:
  <конфигурация без изменений>
  services:
    deploy_group: vm_wf_default_group
    zero_secrets:
      copy_files:
        - file: "{{ distr_unpack_dir }}/package/conf/templates/role_id.j2"
          target: "{{ target_path }}"
          template: true
        - file: "{{ distr_unpack_dir }}/package/conf/templates/wrapped_token.j2"
          target: "{{ target_path }}"
          template: true
        - file: "{{ distr_unpack_dir }}/package/conf/templates/ca_certs.j2"
          target: "{{ target_path }}"
          template: true
        - file: "{{ distr_unpack_dir }}/package/conf/templates/test1.j2"
          target: "{{ target_path }}"
          template: true
```

В файле **environment.json** необходимо добавить сценарий (playbook) с именем  `VM_SERVICE_<имя сервиса из any_apps.services >`:

```json
{
  "playbooks_fpi": {
    "VM_SERVICE_ZERO_SECRETS": {
      "id": 30
    }
  }
}
```

:::{important}
Требования к именованию `playbooks_fpi`:
- формат snake_case;
- регистр UpperCase.
:::

В текущем примере CDJE при выборе сценария `VM_SERVICE_ZERO_SECRETS` запустится копирование файлов, объявленных в
блоке `zero_secrets`. Подробнее об этом в инструкции [Настройка интеграции с HashiCorp для развертывания на VM master-SSD](vm-configuration.md).

## Инициализация демона Linux с помощью VM_SERVICE

:::{important}
Данный скрипт может быть выполнен на среде исполнения, если исполняемый пользователь имеет права на создание демона.
:::

Пример файла **distrib.yaml**:

```yaml
any_apps:
  ...
  services:
    deploy_group: vm_deploy_dgsw_agent
    copy_files:
      - file: "{{ distr_unpack_dir }}/package/conf/data/dgsw-agent/dgsw-agent.service.j2"
        template: true
        target:
          - "{{ WorkingDirectory }}/dgsw-agent"
          - "0640"
    init_service: "{{ distr_unpack_dir }}/package/conf/scripts/dgsw-agent/services/create-service-dgsw-agent.sh"
```

Пример скрипта **create-service-dgsw-agent.sh**:

```bash
#!/bin/bash
mkdir -p {{ WorkingDirectory }}/{{ fp_entry }}
sudo ln -sf {{WorkingDirectory}}/{{ fp_entry }}/dgsw-agent.service /etc/systemd/system/dgsw-agent.service 
sudo systemctl daemon-reload;
sudo systemctl enable {{ fp_entry }};
```

```ini
[Unit]
Description=dgsw-agent
ConditionPathExists={{ WorkingDirectory }}/dgsw-agent
After=network.target
[Service]
Type=simple
User={{ ansible_user }}
WorkingDirectory={{ WorkingDirectory }}/dgsw-agent
ExecStart={{ WorkingDirectory }}/dgsw-agent/dgsw-agent -dgsw-agent-config-path {{ WorkingDirectory }}/dgsw-agent/dgsw-agent-config.yml -applications-config-path {{ WorkingDirectory }}/dgsw-agent/applications-config.yml
Restart=always
RestartSec=10
StandardOutput=syslog
StandardError=syslog
SyslogIdentifier=dgsw-agent.service
[Install]
WantedBy=multi-user.target
```

## Миграция базы данных с помощью VM_SERVICE

Требуется выполнить следующие шаги:

1. В репозитории **common** или в репозитории приложения необходимо обновить файл **inventory**:

   ```ini
   [local]
   localhost ansible_connection=local

   # Группа хоста для выполнения скриптов Flyway. Имя группы 'vm_slave' фиксировано
   [vm_slave:children]
   local

   [hosts:children]
   local
   vm_slave
   ```

2. Дополнить файл **distrib.yml**:

   ```yaml
   any_apps:
      services:
      # Копирование файлов исполнения и скрипты БД
      deploy_group: vm_slave # группа хостов, на которых выполнится скрипт
      db_update:
         command: "{{ distr_unpack_dir }}/package/conf/scripts/db_update_flyway.sh" # вызов скрипта
         copy_files:
           - file: "{{ distr_unpack_dir }}/package/bh/flyway-commandline-8.5.0.zip"
             target:
               - "/tmp/copyFile/"
               - "0640"
           - file: "{{ distr_unpack_dir }}/package/db/test-flyway-custom.zip"
             target:
               - "/tmp/copyFile/"
               - "0640"
   ```

3. Активировать на UI сценарий (playbook) `VM_SERVICE`. Дополнить блок `playbooks_fpi` в файле **environment.json**:

   ```json
   {
      "playbooks_fpi": {
         // ...
         "VM_SERVICE_DB_UPDATE": {
            "id": 37
         },
         // ...
      }
   }
   ```

4. Добавить в дистрибутив скрипт развертывания, содержащий этап миграции базы данных.  
   Все скрипты в дистрибутиве расположены в директории `package/conf/scripts/*.sh`. Для использования их в файле **distrib.yml**
   указывается запись `db_update: "{{ distr_unpack_dir }}/package/conf/scripts/db_update_flyway.sh"`.  

   Пример файла **db_update_flyway.sh** c Flyway:

   ```bash 
   #!/bin/bash
   ## Развертывание Базы данных
   # Пример вызова миграции базы данных
   # Подготовка окружения
   # ! Важно проверить и отладиться на используемом дистрибутиве, так как пути могут изменяться
   unzip  /tmp/copyFile/flyway-commandline-8.5.0.zip -d "{{ tmp_deploy_dir }}/flyway"  > /dev/null
   unzip  /tmp/copyFile/db-scripts.zip -d "{{ tmp_deploy_dir }}/test-flyway-custom"  > /dev/null
   export PATH=$PATH:'{{ tmp_deploy_dir }}/flyway/flyway-8.5.0/'
   
   
   
   export FLYWAY_USER='{{ EFS_DB_POSTGRE_ADMIN }}'
   export FLYWAY_PASSWORD='{{ EFS_DB_POSTGRE_PASS }}'
   export FLYWAY_SCHEMAS='ext'
   export FLYWAY_URL='jdbc:postgresql://{{ EFS_DB_POSTGRE_HOST }}:{{ EFS_DB_POSTGRE_PORT }}/{{ EFS_DB_POSTGRE_NAME }}'
   export FLYWAY_LOCATIONS="filesystem:{{ tmp_deploy_dir }}/test-flyway-custom/flyway/scripts"
   # tmp_deploy_dir - workdir основное окружения, временная папка которая будет очищена после исполнения скрипта
   flyway -ignoreMissingMigrations="true" -jarDirs={{ tmp_deploy_dir }}/flyway/flyway-8.5.0/drivers/ migrate \
   -baselineOnMigrate=true \
   -baselineVersion=0 \
   -table=SCHEMA_VERSION_HISTORY \
   -encoding=CP1251 \
   -outOfOrder=true \
   -outputType=json > output.log 2>1
   # Так как Flyway не возвращает exit 1, необходимо анализировать лог-файл
    
    
   # Если в вводе обнаружена строка с ошибкой ("error" или "ERROR"), операция прерывается, 
   # а stdout дополняется содержимым ошибки
   if grep -q "error\\|ERROR" output.log ; then
       echo "BD migrate error "
       cat output.log
       exit 1
   else
       echo "BD migrate done"
   fi
   ```

   Скрипт непосредственно выполнится на slave Jenkins.


## Формирование артефакта

`any_apps` позволяет сохранять в Jenkins build artifacts промежуточные лог-файлы, а также артефакты, созданные скриптом.

Лог-файлы STDOUT будут сохраняться безусловно.
Чтобы сохранить дополнительный файл (артефакт), необходимо его разместить в специальной директории `$ARTIFACTS_DIR`.

`$ARTIFACTS_DIR` — это  переменная окружения, которая доступна при вызове скриптов, в блоках `VM_DEPLOY`,`VM_STOP`,`VM_START`,`VM_SERVICE`.

```bash
# Копирование файла в хранилище артефактов 
cp my_files.data $ARTIFACTS_DIR/ 

# Передача пути в custom утилиты 
LIQUIBASE_LOG_FILE="$ARTIFACTS_DIR/liq_$(date +%s%3N).log"
liquibase --log-level=debug --log-file="$LIQUIBASE_LOG_FILE" update
```

## Настройки компонента Deploy tools (CDJE)

Процесс развертывания CDJE описан в [инструкции по установке](../../installation-guide/index.md). В текущем разделе
описаны действия для настройки Jenkins job с последующей установкой.

1. Для Deploy необходимо отредактировать файл **environment.json**:
    1. Необходимо настроить свое окружение.  
       В большинстве случаев таких окружений может быть несколько. При конфигурации Jenkins job были заполнены
       параметры `CONFIG_DIR_LIST`
       и `ENVIR`. `CONFIG_DIR_LIST` определят папку с конфигурациями в репозитории **common**. `ENVIR` определят набор
       переменных, доступных для используемого проекта в файле **environment.json** (подробнее
       можно прочитать в [инструкции по развертыванию](../../installation-guide/index.md)).
    2. В текущем примере для простоты описания зададим параметры `CONFIG_DIR_LIST=IFT:IFT`, `ENVIR=ift`. Они задаются
       непосредственно в Jenkins, как в Service job, так и Deploy job. Пример:
       ![](./resources/Jenkins.png)
    3. После миграции и первичной настройки необходимо заполнить файл **environment.json**. Например, в блоке
       `ift` (`ENVIR=ift`):
       ```bash
        ...
       "ift": {
        ...
        # Сценарии (playbooks) для Deploy FP 
        "playbooks_fpi": {
          ...
          # Остановка модулей (disable module)
          "VM_STOP": {
            "id": 29
          },
          # Запуск модулей (start module)
          "VM_START": {
            "id": 30
          },
          # Установка модулей (enable module)
          "VM_DEPLOY":{
            "id": 31
          },
          # Вызов сервисных скриптов 
          "VM_SERVICE_<>"{
            "id": 32
          }
        },
        ...
        }
       ```
    4. Необходимо добавить приложение в **subsystems.json**, если это не было сделано ранее:
        ```bash
          # Название приложения
          # Хорошей практикой является использовать корректное имя (официальное сокращение)
          "DEVOPS":{
          # Тип для дистрибутива на WildFly используется приложением
          "fpType": "fp",
          # Имя fp
          "fpi_name": "devops-module",
          # Название артефакта в Nexus
          "artifactId": "devops",
          # Фильтр версии. Не рекомендуется использовать "*".
          "versionFilter": "*"
         }
        ```
    5. Настройка списка хостов. Возможны следующие варианты:
        1. С использованием файла **global inventory**:
        
            Файл размещается по пути `<common-репозиторий>/<папка конфигурации (IFT)>/ansible/globalInventory`:

            ```yaml
            # Файл предназначен для предотвращения установки на чужой КТС
            # local необходим для вызова шаблонизации файла, категорически не рекомендуется удалять данный параметр
            [local]
            localhost ansible_connection=local
            
            # Основная группа
            [hosts:children]
            local
            vm_wf_default_group
            
            # Группа для WF Default name = vm_wf_default_group. Для использования собственной группы задайте ее в параметре deploy_group файла distrib.yml
            # Группа должна начинаться с "vm_"
            [vm_wf_default_group]
            tklia-pprb00285 ansible_host="<host-name>" ansible_user="wfadmin" ansible_ssh_private_key_file="{{ WF_SSH_KEY }}"
            ```
        2. С использованием локального файла **inventory** в репозитории приложения:

           После первой миграции и создания ветки в репозитории приложения необходимо создать файл **inventory**, размещаемый по пути `<репозиторий приложения>/<папка конфигурации (IFT)>/conf/inventory/inventory`.
           
           ```yaml
              # Группа для WF Default name = vm_wf_default_group. Для использования собственной группы необходимо задать ее в параметре deploy_group файла distrib.yml
              # Группа должна начинаться с "vm_"
              [vm_wf_default_group]
              tklia-pprb00285 ansible_host="<host-name>" ansible_user="wfadmin" ansible_ssh_private_key_file="{{ WF_SSH_KEY }}"
           ```

           При развертывании текущий файл дополнит файл **globalInventory** и выполнит установку приложения. Использование отдельного файла не оказывает существенного влияния на процесс, однако позволяет структурированно разделить файл **inventory** по приложениям.
