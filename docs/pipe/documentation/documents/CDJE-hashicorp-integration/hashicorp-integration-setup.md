# Настройка интеграции с HashiCorp для переноса секретов из Jenkins

## Пререквизиты

+ Jenkins credentials с правами `GET` и `LIST` для подключения к HashiCorp.
+ Переменная стенда в файле _environment.json_ — `"openShiftNewPasswords": "true"`.


Для чтения credentials из HashiCorp Vault необходимо:

1.  Задать параметры в файле ***_global.hashicorp.conf***.
2.  Перенести credentials Jenkins в HashiCorp.
3.  Выполнить настройку AutoInstaller job компонента AutoInstaller (AENG).

## Параметры, задаваемые в environment.json

+ Параметр: **`useSecretManagerForPipelineCreds`**. Значения, которые можно определить параметру:
    + `false` – HashiCorp не используется, credentials берется из Jenkins.
    + `fail` – для получения credentials используется HashiCorp, если возникли проблемы с HashiCorp, Jenkins job завершается с ошибкой. 
  По умолчанию `fail` 

## Параметры, задаваемые в ***_global.hashicorp.conf***

Подробнее об этом в разделе [Работа с целевыми хранилищами секретов](store.md).

Опционально можно указать параметры, которые задействуются при использовании шаблонизации в ссылке credentials или в файлах pipeline_vault.conf/environment_vault.conf:  
`"global.hashicorp.infraPath"`, `"global.hashicorp.infraPathCommon"`, `"global.hashicorp.opsPath"`, `"global.hashicorp.opsPathCommon"`, `"global.hashicorp.infraHashiCorpCred"`, `"global.hashicorp.opsHashiCorpCred"`.

> Эти параметры используются для устранения дублирования в конфигурации секретов. Параметры условно можно разделить:
> - префиксами `ops` и `infra` — разделение секретов на инфраструктурные и секреты сопровождения АС;
> - суффиксом `Common` — разделение секретов общих для всех приложений от частных секретов приложений;
> - параметры, содержащие `path`, — это путь с расположением секрета в структуре HashiCorp; параметры, содержащие `secret`, — ID Credential Jenkins для доступа к указанному в `path` пути.
Также возможно использование собственных имен, придерживаясь маски global.hashicorp.*
**`Пример:`**

```properties
global.hashicorp.hashiCorpTimeout=10
global.hashicorp.opsHashiCorpCred=CredAppRoleTest
global.hashicorp.hashiCorpUrl=http://<host>:<port>
global.hashicorp.opsPathCommon=DEV/RUN4C/FH/KV/
global.hashicorp.infraPathCommon=DEV_DZO/A/DEV/FH/RUN4C/KV/
global.hashicorp.opsPathCommonKV_1=DEV/RUN4C/FH/KV/
global.hashicorp.opsPathCommonPKI=/PKI/fetch/
global.hashicorp.opsPathPasswordsConfKV_1=DEV/RUN4C/FH/KV/passwords_conf/
global.hashicorp.opsPathPasswordsConfKV_2=A/DEV/FH/RUN4C/KV/1/
global.hashicorp.opsPath=A/DEV/FH/RUN4C/KV/
global.hashicorp.opsPathDB=database/pg/static-creds/
global.hashicorp.infraHashiCorpCred=CredAppRoleTestDevDzo
global.hashicorp.opsPathCommonAD=AD/deplopyTools.local
```

## Объявление credentials и секретов, необходимых для работы компонента Deploy tools (CDJE) в pipeline_vault.conf. 

Текущий файл предназначен для формирования в окружении CDJE фиксированных секретов для выполнения задач развертывания. 
Полный список значения ключей приведен в разделе [Шаблон формирования credentials из секретов HashiCorp Vault](vault-conf.md)

**`Пример pipeline_vault.conf:`**
Файл содержит различные конструкции Jinja2 и позволяет, используя collections Ansible HashiCorp Vault, получать и
обрабатывать секреты из HashiCorp Vault (или любой системы, реализующей данный API):  

```jinja
## Для упрощения и сокращения повторяющегося кода можно создовать макрос   
{%- macro print(secret, token) -%}
{% if lookup('env', 'HASHI_VAULT_DEBUG') == 'true' %}
{{ lookup('pipe', 'echo \033[32m Обработка секрета path=' + secret + ' token=' + token + '  \033[0m > /dev/stderr') }}
{% endif %}
{%- endmacro -%}
# Текущий макрос обрабатывает переменную окружения HASHI_VAULT_DEBUG, которая формируется, если выбран параметр DEBUG, и выводит сообщения "Обработка секрета path= "

## При помощи set можно формировать переменные, которые будут доступны в момент шаблонизации. 
## Создана переменная hasSecMan типа bool, которая обрабатывает параметр useSecretManagerForPipelineCreds 
{% set hasSecMan = (useSecretManagerForPipelineCreds != 'false' if useSecretManagerForPipelineCreds is defined else 'true') | bool %}
# Если useSecretManagerForPipelineCreds был задан и его значение не равно false, то hasSecMan будет выставлен в true 

# Используя конструкции "if", можно создать разветвление логики 
{% if hasSecMan %}
# В данном случае поведение обработки этого блока будет зависеть от значения useSecretManagerForPipelineCreds

# Опционально можно создать переменные, которые будут ссылаться на параметры из конфигурационных файлов. 
{% set namespace_id = lookup('custom_vars', 'global.hashicorp.opsPathCommon').split('/')[1] %}
{% set credId = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
{% set credId_infra = lookup('custom_vars','global.hashicorp.infraHashiCorpCred') %}
{% set opsPathCommon = lookup('custom_vars', 'global.hashicorp.opsPathCommon') %}

# Вывод в консоль сообщения с адресом HashiCorp Vault, который используется
{{ lookup('pipe', 'echo \033[34m Адрес hashicorp: ' + lookup('env','VAULT_ADDR') + ' \033[0m > /dev/stderr') }}

## Обращение к HashiCorp через плагин community.hashi_vault.hashi_vault

{% set secmanUserPassCreds = lookup('community.hashi_vault.hashi_vault', opsPathCommon  + 'user_pass_tech',namespace='', token=lookup('vars',credId)) %}

#Обработка ответа в типовые переменные
maven_username={{ secmanUserPassCreds['secretUsername'] }}
maven_password={{ secmanUserPassCreds['secretPassword'] }}

git_username={{ secmanUserPassCreds['secretUsername'] }}
git_password={{ secmanUserPassCreds['secretPassword'] }}

{% endif %}
```

## Перенос Jenkins credentials в HashiCorp

Список поддерживаемых пайплайном секретов для миграции в HashiCorp.

**`Jenkins credentials`**

Секрет | Deploy tools | Примечание
:--- | :--- | :---
Логин пароль от zabbix | `"ZabbixCred": "registry_user_cred",` | Ключ секрета в формате JSON: <br> `{` <br> &nbsp;&nbsp;&nbsp; `"secretUsername": "Someuser",` <br> &nbsp;&nbsp;&nbsp; `"secretPassword": "Somepass"` <br> `}`
Пароль для шифрования *_password.conf* | `"openshiftOpsPasswordsCred": "vault_cred_openshift_ops",` | Ключ секрета в формате JSON: <br> `{` <br> &nbsp;&nbsp;&nbsp; `"secretString": "Somepass"` <br> `}` 
Токен сервисного аккаунта для создания объектов в Kubernetes (OpenShift) | multiCluster.json: <br> **openshiftSATokenCred** | Ключ секрета в формате JSON: <br> `{` <br> &nbsp;&nbsp;&nbsp; `"secretString": "<...>"` <br> `}`
ТУЗ для доступа в Nexus-CD и BB <br><br> При изменении значения в HashiCorp Vault необходима переконфигурация Jenkins job продукта Platform V DevOps Tools (DOT) | `"UserPassCreds": "nexus_user_cred",` | Ключ секрета в формате JSON: <br> `{` <br> &nbsp;&nbsp;&nbsp; `"secretUsername": "Someuser",` <br> &nbsp;&nbsp;&nbsp; `"secretPassword": "Somepass"` <br> `}`
Пароль от _ansible vault_ | `"ansible_vault_id": "vault_cred",` | Ключ секрета в формате JSON: <br> `{` <br> &nbsp;&nbsp;&nbsp; `"secretString": "Somepass"` <br> `}`
Ключи SSH для подключения к виртуальным машинам <br><br> _Credentials следует указывать в секции:_ `credentials` | Имя credentials в **Inventory** | Ключ секрета файл кодированный в base64 в формате JSON: <br> `{` <br> &nbsp;&nbsp;&nbsp; `"secretKeyBase64": "<...>"` <br> &nbsp;&nbsp;&nbsp; `"secretPassphrase": "passphrase"` <br> `}`
**gatewayClientCer** (доступ к шлюзу) <br> Клиентский сертификат для mTLS загрузчиков | `"gatewayClientCer": "gateway_client_cer",` | Ключ секрета файл кодированный в base64 в формате JSON: <br> `{` <br> &nbsp;&nbsp;&nbsp; `"secretFileBase64": "<...>"` <br> `}`
**gatewayClientKey** (доступ к шлюзу) <br> Закрытый ключ для mTLS загрузчиков | `"gatewayClientKey": "gateway_client_key",` | Ключ секрета файл кодированный в base64 в формате JSON: <br> `{` <br> &nbsp;&nbsp; `"secretFileBase64": "<...>"` <br> `}`
**gatewayClientKeystore** (доступ к шлюзу) <br> Хранилище доверенных сертификатов для mTLS загрузчиков | `"gatewayClientKeystore": "gateway_client_keystore"` | Ключ секрета файл кодированный в base64 в формате JSON: <br> `{` <br> &nbsp;&nbsp;&nbsp; `"secretFileBase64": "<...>"` <br> `}` 
Доступ **registry** в Orchestration job | `"oseImagePullSecretCredId": "registry_user_cred",` | Ключ секрета в формате JSON: <br> `{` <br> &nbsp;&nbsp;&nbsp; `"secretUsername": "Someuser",` <br> &nbsp;&nbsp;&nbsp; `"secretPassword": "Somepass"` <br> `}`

**`Исключения:`**

+ Секреты, которые не выносятся в **Hashicorp**.

    Секрет | Deploy tools
    --- | --- 
    SSH закрытый ключ для доступа в bitbucket | Jenkins Credentials <br> (SshKeyCreds)

## Настройка AutoInstaller job компонента AutoInstaller (AENG)

В репозитории со сценарием развертывания в файле параметров
*installer.properties* / *installer.yml* необходимо задать следующий набор параметров:

+   `hashiCorpVault: true` — включает получение секретов из HashiCorp
    Vault.
+   `hashiCorpTokenCredentialsId: "credentialsId"` — идентификатор
    Jenkins credentials в которых хранится токен для авторизации в
    HashiCorp Vault.
+   Пути в HashiCorp Vault до следующих секретов:
    +   **jenkins.nexus.jenkinsCred**;
    +   **secrets.jenkinsCred**.

## Настройка интеграции с HashiCorp для переноса секретов из файлов _passwords.conf и secret.yml

### Настройка компонента Deploy tools (CDJE)

Формат занесения секрета в HashiCorp:

```json
{
    "someSecretName" : "secretValue",
    "someElseSecretName" : "secretValue"
}
```

## Примеры конфигураций environment_vault.conf

Текущий файл опционален. Рекомендован к использованию в случае, если приложения используют большое количество секретов.
pipeline_vault.conf содержит credentials, необходимые для работы конвейера (pipeline) и интеграции (например, логины и пароли для импорта).
environment_vault.conf содержит секреты, необходимые для развертывания приложений. Для многих этапов он не требуется и поэтому может не обрабатываться.
Например, если выполняется миграция только для дистрибутива, тогда секреты приложения не требуются и нет необходимости обрабатывать данный файл.

Синтаксис такой же, как и в pipeline_vault.conf:

```jinja
# Макрос 
{%- macro print(secret, token) -%}
{% if lookup('env', 'HASHI_VAULT_DEBUG') == 'true' %}
{{ lookup('pipe', 'echo \033[32m Обработка секрета path=' + secret + ' token=' + token + '  \033[0m > /dev/stderr') }}
{% endif %}
{%- endmacro -%}



{% set hasSecMan =  false | bool %}

{% if hasSecMan %}

{% set namespace_id = lookup('custom_vars', 'global.hashicorp.opsPathCommon').split('/')[1] %}
{% set credId = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
{% set opsPathCommon = lookup('custom_vars', 'global.hashicorp.opsPathCommon') %}
## вывод сообщения 
{{ lookup('pipe', 'echo \033[34m Адрес hashicorp: ' + lookup('env','VAULT_ADDR') + ' \033[0m > /dev/stderr') }}

{{ lookup('pipe', 'echo \033[32m Обрабатывается секрет в KV1 engine  \033[0m > /dev/stderr') }}
{{ lookup('pipe', 'echo \033[32m Обработка секрета path=' + opsPathPasswordsConfKV_1 + ' namespace=' + namespace_id + ' token=' + credId + '  \033[0m > /dev/stderr') }}
# KV1 поддерживает запрос list - поэтому все секреты можно забрать в цикле. 
{% for secret_entry in lookup('community.hashi_vault.hashi_vault_list', 'path=' + opsPathPasswordsConfKV_1, namespace='',token=lookup('custom_vars', credId)).split(',') %}
{% if not secret_entry.endswith('/') %}
{{ print( opsPathPasswordsConfKV_1 + ':' + secret_entry,credId) }}
{% set results=lookup('community.hashi_vault.hashi_vault', 'secret=' + opsPathPasswordsConfKV_1 + secret_entry, namespace='',token=lookup('custom_vars', credId)) %}
{% for key, value in results.items() %}
{{ key }}={{ value }}
{% endfor %}
{% endif %}
{% endfor %}

{% endif %}
```

:::{important}
Для получения из HashiCorp SSH-ключей, содержащихся в inventory, необходимо явно указать credentials SSH-ключей в pipeline_vault.conf.
 **`Например`**: если в inventory содержится ключ `{{ kafka_ssh_cred }}`,  
 pipeline_vault.conf содержит `"kafka_ssh_cred=<base64>`.   
 ```jinja
    {% set secmanSshKeyCreds = lookup('community.hashi_vault.hashi_vault', opsPathCommon  + 'git_ssh_tech',namespace='', token=lookup('vars',credId)) %}
    kafka_ssh_cred={{ secmanSshKeyCreds['secretKeyBase64'] | b64decode | b64encode }}
    kafka_ssh_cred_user={{ secmanSshKeyCreds['secretUsername'] }}
 ```
:::

### Пример заполнения файла environment.json

`SshKeyCreds` — добавлен в исключения, это единственный Jenkins credentials, который необходим для скачивания репозитория common.  

```json
"__default": {
     "credentials": {
         "SshKeyCreds": "git_ssh_tech",
     }
}
```

:::{important}
`SshKeyCreds` можно не указывать, если используется один и тот же SSH-ключ для скачивания всех репозиториев.
:::

### Пример заполнения файлов

***multiClusters.json:***

```json
"datacenters": {
    "sk(idevgen)": {
      /* ... */
       "openshiftSATokenCred": "ключ секрета из pipeline_vault.conf",
      /* ... */
```

Также можно переопределить способ получения секретов для конкретной
конфигурации развертывания. Для этого необходимо переопределить значение
в справочнике конфигураций (файл *subsystems.json*):

***subsystems.json:***

```json
{
  /* ... */
  "CONFIGURATION_KEY": {
  /* ... */
    "fpType": "bts",
    "useSecretManagerForPipelineCreds": "fail",
  /* ... */
  },
/* ... */
}
```

## Настройка интеграции для Service job

С целью обеспечения интеграции HashiCorp для **Service job** необходимо в Jenkins в параметрах настраиваемой job указать
следующие значения:
**Пример:**

+ **CUSTOM_USER_PASS_CREDS**=`hashicorp:<infraHashiCorpCred>:CI02707148_CI02716020/A/PLTFR/JEN/EFS/KV/:user_pass_tech` —
  параметры учетной записи (credentials).
+ **useSecretManagerForPipelineCreds**=`fail`.
+ **HASHICORP_URL**=`https://ift.secrets.<host-name>` — указать адрес до HashiCorp.
