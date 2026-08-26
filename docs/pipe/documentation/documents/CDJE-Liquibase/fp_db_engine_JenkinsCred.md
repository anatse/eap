# Пример организации доставки чувствительных данных из HashiCorp Database Secrets Engine через конфигурацию репозитория приложения с использованием `AppRole`, объявленной в distrib.yaml

В современных DevOps-процессах управление чувствительными данными (логины, пароли, сертификаты) требует строгого
разделения ответственности между администраторами стенда и приложений. Архитектура DOT позволяет реализовать
эту задачу через разделение конфигураций в двух репозиториях:

1. **common** — управляет общими настройками стенда (URL, роли, параметры Vault).
2. **app** — содержит конфигурации, специфичные для приложения (ключи доступа, пути к секретам).

Принцип разделения ролей:
* Администратор приложения имеет доступ только к репозиторию **app**. Он не может изменять настройки HashiCorp Vault, так как они хранятся в репозитории **common**.
* Администратор стенда управляет всеми глобальными параметрами Vault и Jenkins Credential ID.
* Разработчик в дистрибутиве формирует имя Jenkins Credential ID для своего приложения. 

## Пример конфигурации дистрибутива

Файл **distrib.yaml** содержит настройки для выполнения скриптов миграции баз данных:

```yaml
dbscripts:
   - file: "package/db/db.zip"
     url: "{{ lookup('vars', 'jdbc.db.url') }}"
     schema: "<Прикладная схема>"
     username: "{{ lookup('vars', 'jdbc.db.user') }}"
     password: "{{ lookup('vars', 'jdbc.db.password') }}"


jenkinsCredentials:
  dbAppRole1: "{{ distrib_hashicorp_cred_ift | default( STAND_ID + '_ci00000000' + (DB_SCHEMA_SUFFIX | lower)) }}"
  dbAppRole2: "{{ distrib_hashicorp_cred_ift | default('CredAppRoleCustom') }}"

```

В конфигурационном файле **parameters/<имя_приложения>.conf** указывается путь к секрету в HashiCorp Database Secrets Engine:

```properties
<имя_приложения>.hashicorp.db.1=dbAppRole1:jdbc.db.user:jdbc.db.password:<...>
```

:::{attention}
Администратор приложения может изменять только имя параметра и его значение. Глобальные настройки Vault находятся в репозитории **common**.
:::


Формат параметра:
* `<имя_приложения>` берется из **subsystem.json** (например, **devops_test_fp**).
* `hashicorp.db.<номер>` — уникальный идентификатор секрета (например, **.db.1**).

Значение состоит из:
* `dbAppRole1` - имя `AppRole` из `jenkinsCredentials`  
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
devops_test_fp.hashicorp.db.1=dbAppRole1:DB_POSTGRE_ADMIN:DB_POSTGRE_PASS:<...>
devops_test_fp.hashicorp.db.2=dbAppRole2:jdbc.db.user:jdbc.db.password:<...>
```

## Настройка репозитория common

Глобальные параметры в **_global.hashicorp.conf**:

```properties
global.hashicorp.opsHashiCorpCred=<Jenkins Cred I AppRole> # Jenkins Cred ID для авторизации  HashiCorp общий для всего стенда  
global.hashicorp.hashiCorpUrl=https://host:port # URL HashiCorp 
global.hashicorp.opsPathCommon=DEV/RUN4C/KV/
global.hashicorp.namespace='DEVELOP' #namespace  
global.hashicorp.opsPathDB=database/pg/static-creds/ # путь к HashiCorp Database secrets engine
```

Описание параметров:

* `global.hashicorp.opsHashiCorpCred` — Jenkins Credential ID для авторизации в Vault (устанавливается администратором стенда).

:::{attention}
Jenkins Credential ID для авторизации HashiCorp задаются администраторами стенда в репозитории **common**, а также разработчиками в дистрибутиве в файле distib.yaml, значение которого можно унифицировать используя jinja2.

Администратор приложения не может изменять конфигурацию из репозитория приложения.
:::

### Шаблон обработки секретов в environment_vault.conf

```jinja
{# macro для вывода сообщений info #}
{%- macro info(text) -%}
{{ lookup('pipe', 'echo -e "\033[32m ' + text + ' \033[0m" > /dev/stderr') }}
{%- endmacro -%}
{# macro для вывода сообщений error #}
{%- macro error(text) -%}
{{ lookup('pipe', 'echo -e "\033[31m ' + text + '  \033[0m" > /dev/stderr') }}
{%- endmacro -%}
{# macro для вывода сообщений debug #}
{%- macro debug(text) -%}
{% if lookup('env', 'HASHI_VAULT_DEBUG') == 'true' %}
{{ lookup('pipe', 'echo -e "\033[34m ' + text + '  \033[0m" > /dev/stderr') }}
{% endif %}
{%- endmacro -%}

{# проверка активации hashicorp #}
{% set hasSecMan = (useSecretManagerForPipelineCreds != 'false' if useSecretManagerForPipelineCreds is defined else 'true') | bool %}


{% if hasSecMan %}
{% set namespace_id = 'DEV_DZO' %}

{{ debug('Адрес hashicorp: ' + lookup('env','VAULT_ADDR') ) }}

{# обработка dbEngine #}
    {% if jenkinsCredentials is defined  %}
        {{ info('Найден jenkinsCredentials в distrib.yml') }}
        {# Получение параметров из конфигурации  subsystem.json #}
        {% set fpi_name = lookup('custom_vars','fpi_name',default='not_found') %}
        {# Поиск параметров, связанных с Vault #}
        {% set vars_with_hashicorp_db=(vars | dict2items | selectattr('key', 'match', '^'+fpi_name+'.hashicorp.db.*$') | list ) %}

        {% for hashi_var in vars_with_hashicorp_db %}
        {# Обработка каждого найденного параметра #}
            {{ debug('Обработка секрета: ' + hashi_var | string ) }}
            {% set hashi_value_list = hashi_var.value.split(':') %}
            {{ debug('Поиск ' + hashi_value_list[0]  + ' в jenkinsCredentials distrib.yml') }}
            {% set cred_db_id_list = (jenkinsCredentials | dict2items | selectattr('key', 'match', '^'+hashi_value_list[0]+'*$') | list) %}
            {% if cred_db_id_list | length > 0 %}
                {{ info( 'Найдена имя appRole в jenkinsCredentials : ' + cred_db_id_list[0].value | string )}}
                {% set token = lookup('custom_vars', cred_db_id_list[0].value, default='undefined') %}
                {% set custom_username = hashi_value_list[1] %}
                {% set custom_password = hashi_value_list[2] %}
                {% set custom_db_path = hashi_value_list[3] %}

                {% if token != 'undefined'%}
                    {% set PGLiquibase = lookup('community.hashi_vault.hashi_vault', custom_db_path, namespace=namespace_id, token=token) %}
{# Формирование переменных для использования в dbscripts #}
{{ custom_username }}={{ PGLiquibase['username'] }}
{{ custom_password }}={{ PGLiquibase['password'] }}
                {{ info('Создана пара секретов : ' + custom_username + ';' + custom_password + ' для базы данных')}}
                {% else %}
                    {{ error('Jenkins cred : ' + cred_db_id_list[0].value   + ' не проинициализирован проверти настройки Jenkins') }}
                {% endif %}
            {% else %}
                  {{ error('Имя appRole: ' + cred_db_id_list[0].value + '  в jenkinsCredentials не найдена') }}
            {% endif %}

        {% endfor %}

     {% endif %}
{% endif %}

```

## Ключевые преимущества подхода

**Разделение ролей**: Администратор приложения работает только с конфигурациями своего приложения, без доступа к глобальным секретам. 
Имя `AppRole` задается на этапе проектирования дистрибутива. Администратор приложения может управлять именем Jenkins Credential, если в дистрибутиве заложена такая возможность.  

**Масштабируемость**: Имена ролей и кол-во определяется самим приложением (дистрибутивом).

**Безопасность**: Чувствительные данные не хранятся в конфигурациях, а извлекаются только во время выполнения.
