# Работа с целевыми хранилищами секретов

## Поддержка в шаблонах Jinja

В CDJE для шаблонизации конфигурационных файлов используются технологии Jinja2 и Ansible.

Набор утилитарных скриптов CDJE, осуществляющих подготовку данных к шаблонизации и вызывающих Ansible с необходимыми входными параметрами, далее по тексту называется **шаблонизатором**.

Использование HashiCorp опционально и отключается флагами `useSecretManagerForPipelineCreds` и `useSecretManagerForSecretFiles`.

## Конфигурирование

### Конфигурационный файл для HashiCorp Vault

Настройка HashiCorp выполнятся в отдельном конфигурационном файле `_global.hashicorp.conf`.
Для него поддерживается шаблонизация содержимым файлов common.conf.yml,enviroment.json, subsystem.json и файлами *conf
из
репозитория common **за исключением файла ssl.conf**.

В common-репозитории должен быть создан файл `_global.hashicorp.conf`:

**_global.hashicorp.conf**:
```
{% set block = env.CONFIG_DIR | upper %} 
{% set sector = env.SECTOR | default('') | upper %} 
{% set envir = env.ENVIR | upper %}
{% set TENANT_CODE = fpConfig.tenant_code | default({{ TENANT_CODE }}) %} // получение tenant_code из subsystem.json,
 если он есть, или из файла common.conf.yml
 
...
global.hashicorp.hashiCorpTimeout=10
global.hashicorp.opsHashiCorpCred=secman_approle_ops
global.hashicorp.opsHashiCorpNamespace=secman_ops_namespace
global.hashicorp.hashiCorpUrl=https://pefs.secrets.ca.<dns-name>
global.hashicorp.opsPath=/CI01915502_{{ configEnv.standCI }}/A/{{ TENANT_CODE }}_{{ block }}/APP/UFS/
global.hashicorp.opsPathCommon=/CI01915502_{{ configEnv.standCI }}/A/COMMON/APP/UFS
global.hashicorp.opsPathCommonPKI=/PKI/fetch
global.hashicorp.opsPathCommonAD=/CI01915502_{{ configEnv.standCI }}/A/{{ TENANT_CODE }}_{{ block }}/AD/<dns-name>/creds
```
Параметры `global.hashicorp.hashiCorpUrl`, `global.hashicorp.opsHashiCorpCred` являются обязательными.

Параметр `global.hashicorp.hashiCorpTimeout` опциональный, если он не указан, должно использоваться значение по умолчанию, равное 10.


Таким образом, минимальной конфигурацией является `_global.hashicorp.conf`:
```
global.hashicorp.hashiCorpUrl=https://pefs.secrets.ca.<dns-name>
global.hashicorp.opsHashiCorpCred=secman_approle_ops
```

### KV и AD секреты в секции Credentials в environment.json

Администраторами из KV в AD должны быть перенесены секреты DOT. Примеры секретов для переноса:

| Назначение | Параметр environment.json |
| --- | --- |
| Логин пароль от Zabbix     | `ZabbixCred`    |
| ТУЗ для доступа в Nexus-CD | `UserPassCreds` |
| Логин пароль автотестов    | `testJobCred`   |

| Назначение | Параметр orchJob.json |
| --- | --- |
| Доступ к registry в Orch job | `oseImagePullSecretCredId` |

| Назначение | Параметр installer.properties |
| --- | --- |
| Доступ к Nexus из автоинсталлятора | `installer.hashiCorp.nexus.token` |

Для перечисленных выше параметров в настройках изменяются ссылки, изменяется путь к секрету и вместо имени секрета указывается роль AD Engine, для которой HashiCorp вернет действующие логин/пароль учетной записи.

В примере предполагается, что в **_global.hashicorp.conf** определены параметры `global.hashicorp.opsHashiCorpCred` и `global.hashicorp.opsPathCommonAD`:

**pipeline_vault.conf**:

```jinja
{% set namespace_id = lookup('custom_vars', 'global.hashicorp.opsPathCommon').split('/')[1] %}
{% set credId = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
{% set opsPathAD = lookup('custom_vars', 'global.hashicorp.opsPathCommonAD') %}
{% set secret_key = 'your_ad_user' %}
{% set hashicorpUserPassCreds = lookup('community.hashi_vault.hashi_vault', 'secret=' + opsPathAD +'/creds/'+secret_key, namespace=namespace_id, token=lookup('custom_vars', credId)) %}

maven_username={{ hashicorpUserPassCreds['username'] }}
maven_password={{ hashicorpUserPassCreds['current_password'] }}

git_username={{ hashicorpUserPassCreds['username'] }}
git_password={{ hashicorpUserPassCreds['current_password'] }}

zabbix_username={{ hashicorpUserPassCreds['username'] }}
zabbix_password={{ hashicorpUserPassCreds['current_password'] }}
```

### Сервисы импорта данных

В **pipeline_vault.conf** должны быть настроены следующие параметры:

```jinja
{% set namespace_id = lookup('custom_vars', 'global.hashicorp.opsPathCommon').split('/')[1] %}
{% set credId = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
{% set opsPathCommonPKI = lookup('custom_vars', 'global.hashicorp.opsPathCommonPKI') %}
{% set credId_infra = lookup('custom_vars','global.hashicorp.infraHashiCorpCred') %}

#  формируем параметры сертификата
{% set data = {
   'common_name': "sample1.dot.solution.sbt",
   'email': "Nigmatulin.Y.A@sbertech.ru",
   'format': "pem",
   'private_key_format': "pem",
   'alt_names': "dot.solution.sbt"
  }
%}
 
## Запрос в HashiCorp 
{% set gatewayClient = lookup('community.hashi_vault.vault_write',opsPathCommonPKI, namespace=namespace_id,token=lookup('vars', credId_infra),data=data).data  %}
# обработка запроса и запись значения в параметры CDJE 
gateway_client_cer="{{ gatewayClient['certificate'] | b64encode  }}"
gateway_client_key="{{ gatewayClient['private_key'] | b64encode }}"
gateway_client_keystore="{{ gatewayClient['ca_chain'] | b64encode }}"
```

В примере предполагается, что в **_global.hashicorp.conf** определены параметры `global.hashicorp.opsHashiCorpCred` и `global.hashicorp.opsPathCommonPKI`.



### Генерация _passwords.conf по ссылке в environment.json

Так как часть секретов из KV Secrets Engine будет переноситься в AD и DB Engine, для которых не поддерживается метод получения списка секретов, и для получения секрета используется имя роли, каждый секрет AD и DB Engine должен быть указан в настройках индивидуально.

В Git-репозитории, в котором хранится _passwords.conf, должен быть создан файл environment_vault.conf — в нем должен быть перечислен набор ссылок на секреты HashiCorp, каждая ссылка размещается на новой строке.

В файле environment_vault.conf указываются:
- ссылки на KV;
- ссылки на секреты DB и AD в формате.

На основе environment_vault.conf генерируется файл _passwords.conf с действующими на момент создания этого файла значениями секретов, после чего должно выполняться его шифрование.

#### Формирование секретов из KV Secrets Engine

Пример шаблона в файле environment_vault.conf:

```
// Обращение к токену только через переменную: т.k global.hashicorp.infraHashiCorpCred -> ссылаеться на переменную токена -> jenkinsCred 
{% set cred_id = lookup('custom_vars','global.hashicorp.infraHashiCorpCred') %}
// пример создания переменной 
{% set namespace_id = lookup('custom_vars','global.hashicorp.infraHashiCorpNamespace') %}


{% for secret_entry in lookup('community.hashi_vault.hashi_vault_list', lookup('custom_vars', 'global.hashicorp.infraPathCommon'),namespace=namespace_id, token=lookup('custom_vars', cred_id)).split(',') %}
{% set results=lookup('community.hashi_vault.hashi_vault', 'secret=' + lookup('custom_vars', 'global.hashicorp.infraPathCommon') + secret_entry, namespace=namespace_id, token=lookup('custom_vars', cred_id)) %}
{% for key, value in results.items() %}
{{ key }}={{ value }}
{% endfor %}
{% endfor %}

```

Необходимо добавить в файл environment_vault.conf конструкцию Jinja2,
используя ``lookup community.hashi_vault.hashi_vault_list``. При обращении к `hashicorp kv1 engine` будет получен список секретов в директории hv.
Далее в цикле используйте ``lookup community.hashi_vault.hashi_vault``. Он считает все секреты из директории.
Полученный результат формируется в строки ключ-значение:
`{{ key }}={{ value }}`.

#### Формирование секретов из DB Engine

Пример шаблона в файле environment_vault.conf:

```
{% set cred_id = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
{% set namespace_id = lookup('custom_vars','global.hashicorp.opsHashiCorpNamespace') %}
jdbc.ufsAuditDS.user={{ lookup('community.hashi_vault.hashi_vault', 'secret='+ lookup('custom_vars', 'global.hashicorp.opsPathDB') +'/'+'role-pangolin-alone-1-master.solution-qadevopstools-secman_test_db_user',namespace=namespace_id, token= lookup('custom_vars', cred_id))['username'] }}
jdbc.ufsAuditDS.password={{ lookup('community.hashi_vault.hashi_vault', 'secret='+ lookup('custom_vars', 'global.hashicorp.opsPathDB') +'/'+'role-pangolin-alone-1-master.solution-qadevopstools-secman_test_db_user',namespace=namespace_id, token= lookup('custom_vars', cred_id))['password'] }}
```

#### Формирование секретов из AD Engine

Пример шаблона в файле environment_vault.conf:

```
{% set cred_id = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
user_pass_tech_password={{ lookup('community.hashi_vault.hashi_vault', 'secret='  + lookup('custom_vars', 'global.hashicorp.opsPath')+'/'+'user_pass_tech', namespace='MyNamespace', token=lookup('custom_vars', cred_id))['current_password'] }}

```

#### Формирование секретов из KV Secrets Engine V2

Пример шаблона в файле environment_vault.conf:

```
{% set cred_id = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
user_pass_tech_user={{ lookup('community.hashi_vault.hashi_vault', 'secret='  + lookup('custom_vars', 'global.hashicorp.opsPath')+'/'+'user_pass_tech', namespace='MyNamespace', token=lookup('custom_vars', cred_id))['secretUsername'] }}
user_pass_tech_password={{ lookup('community.hashi_vault.hashi_vault', 'secret='  + lookup('custom_vars', 'global.hashicorp.opsPath')+'/'+'user_pass_tech', namespace='MyNamespace', token=lookup('custom_vars', cred_id))['secretPassword'] }}

...
```

### Генерация сертификатов/jks/p12 хранилищ по ссылкам из ssl.conf

Пример шаблона в файле ssl.conf для генерации jks:

```
{% set data = {
 'common_name': "имя CN",
 'email': "email ",
 'format': "jks",
 "private_key_format": "jks",
 "passphrase": lookup('vars','nginx_certs_pass'), // ссылка на пароль из файла _passwords.conf (или environment_vault.conf ) 
  "alt_names": "<альтеративный FQDN>"
 } %}

{% set cred_id = lookup('vars','global.hashicorp.opsHashiCorpCred') %}
{% set content = lookup('community.hashi_vault.vault_write', 'MyNamespace/fetch/role-ga-secman-deploy', namespace='MyNamespace',token=lookup('vars', cred_id), data=data).data['certificate']  %}
// вызов lookup pipe необходимо сохранить в таком формате файл HTTPS.jks будет софрмирован в ${WORKSPACE}/HTTPS.jks 
// далее пайплайн его переместит и обновит запись в ssl.conf 
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d  > '+ common_repo + '/ansible/files/ssl/HTTPS.jks') }}
nginx_certs_test=ansible/files/ssl/HTTPS.jks
```
Пример шаблона в файле ssl.conf для kv_1 engine:
```jinja
{% set cred_id = lookup('vars','global.hashicorp.infraHashiCorpCred') %}
{% set namespace_id= lookup('custom_vars','global.hashicorp.opsHashiCorpNamespaceKV_1') %}
{% set content = lookup('community.hashi_vault.hashi_vault', lookup('vars', 'global.hashicorp.opsPathCommonKV_1') + 'KAFKA.jks',namespace=namespace_id, token=lookup('vars', cred_id)).secretFileBase64 | b64decode | b64encode %}
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d >  '+ common_repo + '/ansible/files/ssl/KAFKA.jks') }}
ssl.jdbc.TrustStoreFromFile=ansible/files/ssl/KAFKA.jks
```

### Миграции Liquibase

Шаблоны в ssl.conf для хранилища ключей должно запрашиваться у HashiCorp с параметром `"format": "jks"` (или p12).

Хранилище ключей должно быть защищено паролем при помощи passphrase (см. раздел о работе с PKI Secrets Engine).

Каждое хранилище запрашивается отдельно.

В distrib.yml в секции dbscripts разработчиком задаются параметры соединения с БД для Liquibase.

**distrib.yml**

```
dbscripts:
- file: "package/db/postgre-db.zip"
  url: {{ SOME_JDBC_URL }}
  schema: "..."
  username: "{{ lookup('custom_vars','jdbc.db1.user') }}"
  password: "{{ lookup('custom_vars','jdbc.db1.password') }}"
```

Для mTLS соединений с БД в файле ssl.conf также должны быть заполнены настройки, которые будут использованы при обращении к HashiCorp.

:::{attention}
Для mTLS соединений с БД Oracle необходимо использовать драйвер Ojdbc8 и выше.
:::

**ssl.conf**

```
{# Формирование атрибутов для JKS store (подробнее об этом в разделе "Инструкция по интеграции с HashiCorp Vault") #}
{% set data = {
 'common_name': "имя CN",
 'email': "email @ ",
 'format': "jks",
 "private_key_format": "jks",
 "passphrase": lookup('vars','ssl.jdbc.keyStorePassword'), // ссылка на пароль из файла _passwords.conf (или environment_vault.conf ) 
 "alt_names": "<альтеративный FQDN>"
 } %}
{# опционально если нет директории /ansible/files/ssl/ в common #}
{{ lookup('pipe', 'mkdir -p > '+ common_repo + '/ansible/files/ssl/') }}


{% set cred_id = lookup('vars','global.hashicorp.opsHashiCorpCred') %}
{% set content = lookup('community.hashi_vault.vault_write', 'MyNamespace/role-ga-secman-deploy', namespace='MyNamespace',token=lookup('vars', cred_id), data=data).data['certificate']  %}
{# вызов lookup необходимо сохранить в таком формате, файл HTTPS.jks будет софрмирован в ${WORKSPACE}/DB_KEY_STORE.jks #}
{# далее пайплайн его переместит и обновит запись в ssl.conf #}
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d  > '+ common_repo + '/ansible/files/ssl/DB_KEY_STORE.jks') }}
ssl.jdbc.KeyStoreFromFile=ansible/files/ssl/<DB_KEY_STORE.jks>

// Формирование атрибутов для JKS store (подробнее об этом в разделе "Инструкция по интеграции с HashiCorp Vault") 
{% set data = {
 'common_name': "имя CN",
 'email': "email ",
 'format': "jks",
 "private_key_format": "jks",
 "passphrase": lookup('vars','ssl.jdbc.trustStorePassword'), // ссылка на пароль из файла _passwords.conf (или environment_vault.conf ) 
  "alt_names": "<альтеративный FQDN>"
 } %}

{% set content = lookup('community.hashi_vault.vault_write', 'MyNamespace/PKI/fetch/role-ga-secman-deploy', namespace='MyNamespace',token=lookup('vars', cred_id), data=data).data['certificate']  %}
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d  > '+ common_repo + '/ansible/files/ssl/DB_TRUST_STORE.jks') }}
ssl.jdbc.TrustStoreFromFile=ansible/files/ssl/DB_TRUST_STORE.jks

```

При формировании строки запуска Liquibase сначала осуществляется поиск блока настроек для URL.

Если найден соответствующий блок настроек, в нем по ключам `KeyStoreFromFile` и `TrustStoreFromFile` определяются хранилища ключей.
Изменяется логика определения необходимости заполнения параметров JSSE.

Поддерживается режим аутентификации с БД по сертификату. В случае, если логин — пустая строка, в командную строку запуска Liquibase не подставляется параметр `--username`, если пароль — пустая строка, то не подставляется параметр `--password`. При этом сами переменные должны быть явно заданы в файлах с параметрами, но иметь значение — пустая строка. Если параметры не указываются в passwords.conf или environment_vault.conf, чтобы не возникало ошибок поиска несуществующих параметров, разработчики должны использовать в distrib.yml шаблон с директивой default.

## Переопределение шаблонов и параметров для конкретного компонента в файлах ssl.cong, environment_vault.conf

Для переопределения шаблонов можно воспользоваться служебной переменной `fpConfig`.

Пример шаблона с варьированием `namespace` по параметру `fpi_name` в subsystem.json:

```
//Условный default 
{% set namespace_id= lookup('custom_vars','global.hashicorp.opsHashiCorpNamespaceKV_1') %}

{% set cred_id = lookup('vars','global.hashicorp.infraHashiCorpCred') %}

{# опционально если нет директории /ansible/files/ssl/ в common #}
{{ lookup('pipe', 'mkdir -p > '+ common_repo + '/ansible/files/ssl/') }}

{% set content = lookup('community.hashi_vault.hashi_vault', lookup('vars', 'global.hashicorp.opsPathCommonKV_1') + 'KAFKA.jks',namespace=namespace_id, token=lookup('vars', cred_id)).secretFileBase64 | b64decode | b64encode %}
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d >  > '+ common_repo + '/ansible/files/ssl/KAFKA.jks') }}
ssl.jdbc.TrustStoreFromFile=ansible/files/ssl/KAFKA.jks
```

В subsystem.json для каждого компонента можно завести настройки HashiCorp для каждой функциональной подсистемы:

```
"DEVOPS_TEST_FP_SEGMENT": {
    "nexus_repo": "PROD",
    "groupId": "test",
    "sectorId": "CORE",
    "fpType": "bts",
    "fpi_name": "devops_test_fp",
    "opsHashiCorpNamespace": 'DEVOPS_TEST_FP_SEGMENT_HV_NS',
    "opsPath": "DEVOPS/TEST/FP/HV/opsPath/",
    "opsHashiCorpCred": "Jenkins_ID", -- Jenkisn Credentials содержит токен от HV 
    "opsPathDB": "...",
    "artifactId": "AS_Test",
    "versionFilter": "D-01",

}
```

Ко всем переменным в **subsystem.json**, кроме `cred(opsHashiCorpCred)`, можно обратиться в файлах **ssl.conf**, **hashicorp_passwords**, через переменную `fpConfig`.

```
{% set namespace_id= lookup('custom_vars','fpConfig.opsHashiCorpNamespace') %}
```

Credentials необходимо проинициализировать. Так как процесс инициализации происходит один раз, его необходимо объявить в файле **_global.hashicorp.conf**.

Для Credentials зафиксированы следующие именованные параметры:
* `global.hashicorp.opsHashiCorpCred`;
* `global.hashicorp.infraHashiCorpCred`;
* `global.hashicorp.fpHashiCorpCred`.

Пример объявления Credentials:

```
global.hashicorp.infraHashiCorpCred=<Jenkins_id>
global.hashicorp.fpHashiCorpCred=lookup('custom_vars','fpConfig.opsHashiCorpCred')
```

Кроме того, если необходимо глобализировать параметры функциональной подсистемы, на момент инсталляции можно переопределить остальные параметры в  `_global.hashicorp.conf`.

```
global.hashicorp.opsHashiCorpNamespace=lookup('custom_vars','fpConfig.opsHashiCorpNamespace')
...

...
```
