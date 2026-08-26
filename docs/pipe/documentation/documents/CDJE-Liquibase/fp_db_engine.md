# Организация доставки чувствительных данных из HashiCorp Database Secrets Engine через конфигурацию репозитория приложения

В современных DevOps-процессах управление чувствительными данными (логины, пароли, сертификаты) требует строгого 
разделения ответственности между администраторами стенда и приложений. Архитектура DOT позволяет реализовать 
эту задачу через разделение конфигураций в двух репозиториях:

1. **common** — управляет общими настройками стенда (URL, роли, параметры Vault).
2. **app** — содержит конфигурации, специфичные для приложения (ключи доступа, пути к секретам).

Принцип разделения ролей:
* Администратор приложения имеет доступ только к репозиторию **app**. Он не может изменять настройки HashiCorp Vault, так как они хранятся в репозитории **common**.
* Администратор стенда управляет всеми глобальными параметрами Vault и Jenkins Credential ID.

## Пример конфигурации дистрибутива 

Файл **distrib.yaml** содержит настройки для выполнения скриптов миграции баз данных:

```yaml
dbscripts:
   - file: "package/db/db.zip"
     url: "{{ lookup('vars', 'jdbc.db.url') }}"
     schema: "<Прикладная схема>"
     username: "{{ lookup('vars', 'jdbc.db.user') }}"
     password: "{{ lookup('vars', 'jdbc.db.password') }}"
```

В конфигурационном файле **parameters/<имя_приложения>.conf** указывается путь к секрету в HashiCorp Database Secrets Engine:

```properties
<имя_приложения>.hashicorp.db.1=jdbc.db.user:jdbc.db.password:{{ lookup('custom_vars', 'global.hashicorp.opsPathDB') +'role-pangolin-alone-1-master.vdc02-r4c.solution.sbt-qadevopstools-secman_test_db_user' }}
```

:::{attention}
Администратор приложения может изменять только имя параметра и его значение. Глобальные настройки Vault находятся в репозитории **common**.
:::

Формат параметра:
* `<имя_приложения>` берется из **subsystem.json** (например, **devops_test_fp**).
* `hashicorp.db.<номер>` — уникальный идентификатор секрета (например, **.db.1**).

Значение состоит из:
* `jdbc.db.user` — ключ для получения логина.
* `jdbc.db.password` — ключ для получения пароля.
* Путь к секрету в Vault (сформирован через шаблон).

Пример для **subsystem.json**:

```yaml
  "DEVOPS_TEST_FP_DZO": {
    "fpi_name": "devops_test_fp", # имя приложения 
    ...
  }
```

Результирующий параметр:

```properties
devops_test_fp.hashicorp.db.1=jdbc.db.user:jdbc.db.password:{{ lookup('custom_vars', 'global.hashicorp.opsPathDB') +'role-pangolin-alone-1-master.vdc02-r4c.solution.sbt-qadevopstools-secman_test_db_user' }}
```

:::{attention}
Конфигурационный файл из дистрибутива мигрирует в репозитории приложения и далее может быть модифицирован.  
:::

## Настройка репозитория common

Глобальные параметры в **_global.hashicorp.conf**:

```properties
global.hashicorp.opsHashiCorpCred=<Jenkins Cred I AppRole> # Jenkins Cred ID для авторизации  HashiCorp общий для всего стенда  
global.hashicorp.hashiCorpUrl=https://host:8200 # URL К HashiCorp 
global.hashicorp.opsPathCommon=DEV/RUN4C/KV/
global.hashicorp.namespace='DEVELOP' #namespace  
global.hashicorp.opsPathDB=database/pg/static-creds/ # путь к HashiCorp Database secrets engine
global.hashicorp.fpHashiCorpCred={{ 'sa-'+ lookup('custom_vars','fpConfig.fpi_name',default='not_found')+'-appRole'}} # Jenkins Cred ID для авторизации HashiCorp конкретного приложения , 
```

Описание параметров:

* `global.hashicorp.opsHashiCorpCred` — Jenkins Credential ID для авторизации в Vault (устанавливается администратором стенда).
* `global.hashicorp.fpHashiCorpCred` — динамически формируется из имени приложения (`fpi_name`), обеспечивая унифицированные имена для ролей.

:::{attention}
Jenkins Cred ID для авторизации HashiCorp задаются только администраторами стенда в репозитории **common**. 

Администратор приложения не может изменять конфигурацию из репозитория приложения. 
:::

### Шаблон обработки секретов в environment_vault.conf

```jinja
{# Получение параметров из конфигурации #}

{% set cred_db_id_fp = lookup('custom_vars', 'global.hashicorp.fpHashiCorpCred') %} 
{% set token = lookup('custom_vars', cred_db_id_fp) %} 
{% set namespace_id = lookup('custom_vars', 'global.hashicorp.namespace') %} 
{% set fpi_name = lookup('custom_vars','fpConfig.fpi_name',default='not_found') %} # получение имени приложения 
{# Поиск параметров, связанных с Vault #}
{% set vars_with_hashicorp_db=(vars | dict2items | selectattr('key', 'match', '^'+fpi_name+'.hashicorp.db.*$') | list ) %}  # поиск параметра по имени приложения и ключа .hashicorp.db.

{# Обработка каждого найденного параметра #}
{% for hashi_var in vars_with_hashicorp_db %}

    {% set hashi_value_list = hashi_var.value.split(':') %}
    {% set db_username = hashi_value_list[0] %}
    {% set db_password = hashi_value_list[1] %}
    {% set db_db_path = hashi_value_list[2] %}


    {% set PGLiquibase = lookup('community.hashi_vault.hashi_vault', db_db_path, namespace=namespace_id, token=token) %} # запрос в HashiCorp 
    {# Формирование переменных для использования в dbscripts #}
    {{ db_username }}={{ PGLiquibase['username'] }} 
    {{ db_password }}={{ PGLiquibase['password'] }}
{% endfor %}
```

## Ключевые преимущества подхода

**Разделение ролей**: Администратор приложения работает только с конфигурациями своего приложения, без доступа к глобальным секретам.

**Масштабируемость**: Имена ролей автоматически формируются из `fpi_name`, упрощая управление множеством приложений.

**Безопасность**: Чувствительные данные не хранятся в конфигурациях, а извлекаются только во время выполнения.
