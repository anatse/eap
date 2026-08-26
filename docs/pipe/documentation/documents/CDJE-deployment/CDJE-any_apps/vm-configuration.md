# Настройка интеграции с HashiCorp для развертывания на VM master-SSD

## Пререквизиты

+ Инструментарий **Ansible 2.9.14** с **Python 3.6**, библиотекой **hvac** и коллекцией **community.hashivault**.
+ Роль в HashiCorp для использования приложением с интегрированным поставщиком секретов – PKI.

1. В HashiCorp добавить секрет `vm_ssd_secret_id` с полем: 

    ```yaml
    vm_ssd_secret_id: <secret_id созданной роли>
    ```

2. Выполнить настройку репозитория **common**:

   1. Добавить в конфигурационный файл **_environment.json_** в параметр `passwordsConfPath` 
      путь до директории с секретом `vm_ssd_secret_id`.
   2. Добавить в файл **_ssl.conf_** конфигурацию полей сертификата:

      ```
      ssl.hashicorp.<name>.data.<field>=<value>
      ```

## Настройка репозитория приложения

Для настройки репозитория приложения:

1. Добавьте в файл **_custom.property.conf.yml_** следующие параметры:

    ```yaml
    "secman_app_role": "<роль в HashiCorp>"
    "secman_wrap_token_ttl": "<время жизни токен>"
    "secman_tmp_secrets_path": "<временный путь для размещения файлов роли токена и цепочки сертификатов>"
    "secman_role_id": "<role_id роли в HashiCorp>"
    "secman_namespace": "<неймспейс роли>"
    ```

2. Укажите в файле **_custom.property.yml_**:

    ```yaml
    secman_for_vm_ssd_enabled: true
    ```

## Сборка дистрибутива

Перед сборкой дистрибутива необходимо в файле **_distrib.yml_** указать конфигурацию для 
копирования файлов с учетом параметра выключения HashiCorp:

```yaml

"secman_tmp_secrets_path": "/tmp/ssd-master/tmp/"
"target_path": [ "{{ secman_tmp_secrets_path }}/secrets/", "0640" ]
"target_config_path": [ "{{app_tmp_path }}/conf/", "0640" ]
## Подготовить глобальный блок для копирования файлов на VM (текущий блок, может быть переиспользован в других механиках CDJE)
copy_files:
  role_id:
    file: "{{ distr_unpack_dir }}/package/conf/templates/role_id.j2"
    target: "{{ target_path }}"
    template: true
  wrapped_token:
    file: "{{ distr_unpack_dir }}/package/conf/templates/wrapped_token.j2"
    target: "{{ target_path }}"
    template: true
  ca_certs:
    file: "{{ distr_unpack_dir }}/package/conf/templates/ca_certs.j2"
    target: "{{ target_path }}"
    template: true


any_apps_with_secman:
  <имя модуля>:
    copy_files:
      - "{{ copy_files.role_id }}"
      - "{{ copy_files.wrapped_token}}"
      - "{{ copy_files.ca_certs}}"
      - file: "{{ distr_unpack_dir }}/package/conf/templates/app.conf"
        target: "{{ target_config_path }}"
        template: true
      <конфигурация без изменений>

      services:
        deploy_group: vm_wf_default_group
        del_res: "{{ distr_unpack_dir }}/package/conf/scripts/del_res.sh -fl \"{{ del_dir_list }}\""
        zero_secrets:
          copy_files:
            - "{{ copy_files.role_id }}"
            - "{{ copy_files.wrapped_token}}"
            - "{{ copy_files.ca_certs}}"
            - file: "{{ distr_unpack_dir }}/package/conf/templates/test1.j2"
              target: "{{ target_path }}"
              template: true
        <конфигурация без изменений>

any_apps_without_secman:
  <конфигурация без изменений>

any_apps: "{{ any_apps_with_secman if (lookup('vars', 'secman_for_vm_ssd_enabled') | default(false)) | bool else any_apps_without_secman }}"
```

После чего развертывание созданного дистрибутива можно осуществлять через запуск **Deploy job**
отмеченными (в параметрах Jenkins job) сценариями развертывания:

+ `VM_START`;
+ `VM_STOP`;
+ `VM_DEPLOY`.

В `copy_files` допускается использование маски для источника файлов, для этого нужно указать параметр `glob` вместо `file`.

:::{attention}
Допускается использование или `glob`, или `file`.
:::

:::{warning}
Если не найдены файлы по маске `glob`, Deploy job завершится с ошибкой.
:::

Пример:

```yaml
any_apps:
  <имя модуля>:
    copy_files:
      - glob: "{{ distr_unpack_dir }}/package/conf/templates/*.j2"
        target: "{{ target_path }}"
        template: true
      - file: "{{ distr_unpack_dir }}/package/conf/templates/app.conf"
        target: "{{ target_config_path }}"
        template: true
```

## VM_SERVICE для обновления role_id, wrapped_token на среде исполнения

Объявленный блок `copy_files` можно переиспользовать в vm_service для доставки и обновления секретов или иных
конфигурационных файлов. При этом основной сценарий развертывания (`VM_STOP`/`VM_START`/`VM_DEPLOY`) не будет выполнен.

1. В файле **_distrib.yml_** объявите сервисный скрипт в формате map:

    ```yaml
    any_apps:
      <конфигурация без изменений>
      services:
        deploy_group: vm_wf_default_group
        zero_secrets:
          copy_files:
            - "{{ copy_files.role_id }}"
            - "{{ copy_files.wrapped_token}}"
            - "{{ copy_files.ca_certs}}"
            - file: "{{ distr_unpack_dir }}/package/conf/templates/test1.j2"
              target: "{{ target_path }}"
              template: true
    ```

2. В файле **environment.json** добавьте сценарий (playbook) с именем  `VM_SERVICE_<имя сервиса из any_apps.services >`:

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

В текущем примере CDJE при выборе `VM_SERVICE_ZERO_SECRETS` запустит копирование файлов, объявленных в
`any_apps.services.zero_secrets` в файле **distrib.yaml**.

## Проверка работоспособности

+ При включенном параметре `secman_for_vm_ssd_enabled` при успешном завершении Deploy job, в логах будет отображено:

  ```
  TASK: [any-apps-deploy : ANY-APPS-COPY-FILES: template files to host]
  ```

+ Правильные файлы будут перечислены в `<secman_tmp_secrets_path>/`:
  + В файл **role_id** будет записан `<secman_role_id>`.
  + В `wrapped_token` будет указан корректный токен, при раскрытии которого получается:

    ```json
    {"secret_id": "<secret_id созданной роли>"}
     ```

  + В `ca_certs` будет указана цепочка сертификатов в формате PEM.
