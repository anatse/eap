# Шаблон формирования credentials из секретов HashiCorp Vault

Шаблоны стендозависимых секретов для DOT и для разворачиваемых компонентов декларируются раздельно 
в двух файлах:

`pipeline_vault.conf` — шаблоны стендозависимых секретов DOT;
`environment_vault.conf` — шаблоны стендозависимых секретов разворачиваемого компонента.

Файлы должны располагаться в корне репозитория общих стендозависимых параметров или в корне блока, в случае использования блочной структуры репозитория общих стендозависимых параметров.

Файлы должны иметь формат `<ключ>=<значение>`, где в качестве значений могут быть как константы
(для тех потребителей, у которых это не запрещено), так и inline-шаблоны Ansible (Jinja2).
В файлах могут использоваться кодовые блоки Jinja и блоки с комментариями.

Для тех потребителей, у которых нет HashiCorp и в значения используются константы,
должна быть реализована возможность использования зашифрованных файлов.
Для шифрования и расшифровки используется ansible-vault.
Секрет шифрования vaultConfFilesCred задается в environment.json в блоке `credentials`.

## pipeline_vault.conf

Файл pipeline_vault.conf, должен поддерживаться следующими Jenkins job: Deploy job, Service job, Scheduler job, Orch job, Security job, ELK job, Kafka job (файл общий на все Jenkins job).

Файл pipeline_vault.conf может содержать секреты для взаимодействия с хранилищем артефактов и gitApi. 

Поддерживаемые пары секретов: 

```properties
# Для обращения к хранилищем артефактов используя  Maven 
maven_username=<Someuser>
maven_password=<Somepass>

# Для обращения к REST API системе версионирования Git 
git_username=<Someuser>
git_password=<Somepass>

# Для обращения к REST API qgm и подсистем (можно заменить им git_xxx и maven_xxx )
pipeline_username=<Someuser>
pipeline_password=<Somepass>

# Для обращения к REST API Jenkins
jenkins_username=<Someuser>
jenkins_password=<Somepass>

# Логин пароль от Zabbix (при наличии)
zabbix_username=<Someuser>
zabbix_password=<Somepass>

# Токен сервисного аккаунта для создания объектов в Kubernetes/OpenShift
openshift_sa_token=gbhywyw4

# Ключи SSH для подключения к виртуальным машинам
(имя секрета в Inventory)_key_base64=<...>
(имя секрета в Inventory)_passphrase=<...>

# gatewayClientCer (доступ к шлюзу) - клиентский сертификат для mTLS загрузчиков
gateway_client_cer=<base64>

# gatewayClientKey (доступ к шлюзу) - закрытый ключ для mTLS загрузчиков
gateway_client_key=<base64>

# gatewayClientKeystore (доступ к шлюзу) - хранилище доверенных сертификатов для mTLS загрузчиков
gateway_client_keystore=<base64>

# Доступ registry в Orch job
ose_image_pull_secret_username=<Someuser>
ose_image_pull_secret_password=<Somepass>
```


Пример pipeline_vault.conf: 

```jinja
{% set hasSecMan = (configEnv.useSecretManagerForPipelineCreds == 'fail' if configEnv.useSecretManagerForPipelineCreds is defined else 'false') | bool %}
{% if hasSecMan %}
{% set credId = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
{% set opsPathCommon = lookup('custom_vars', 'global.hashicorp.opsPathCommon') %}


# Добавление доменного имени к имени пользователя
{% set secmanUserPassCreds = lookup('community.hashi_vault.hashi_vault', opsPathCommon  + 'user_pass_tech',namespace='', token=lookup('vars',credId)) %}

maven_username={{ secmanUserPassCreds['secretUsername'] }}
maven_password={{ secmanUserPassCreds['secretPassword'] }}

git_username={{ secmanUserPassCreds['secretUsername'] }}
git_password={{ secmanUserPassCreds['secretPassword'] }}

{% endif %}
```

Пример pipeline_vault.conf c расширением логина до полного имени: 

```properties
maven_username={{ secmanUserPassCreds['secretUsername'] + '@<domen>.ru'}}
maven_password={{ secmanUserPassCreds['secretPassword'] }}

git_username={{ secmanUserPassCreds['secretUsername'] }}
git_password={{ secmanUserPassCreds['secretPassword'] }}
```

## environment_vault.conf

Файл содержит секреты подсистемы и может наполняться как содержим _passwords.conf, так и шаблонами из hashicorp_passwords.conf — призван заменить оба файла. 

:::{important}
Для значений паролей в environment_vault.conf существуют следующие ограничения:
- для Platform V DevOps Tools (DOT) 1.7.11 и более ранних версий пароли не должны содержать конструкции Jinja2 типа `{{ { {% %}`, пробелы и спецсимволы: `\`, `/`, `=`, `"`, `'`, `$`;
- для Platform V DevOps Tools (DOT) 1.9.4 и более поздних версий пароли не должны содержать конструкции Jinja2 типа `{{ { {% %}`, пробелы и спецсимволы: `\`, `/`, `=`.
:::

Подробная информация по применению шаблонизации приведена в инструкции [Поддержка типизированных движков в HashiCorp для секретов компонента Deploy tools (CDJE) и приложений](pipeline-engines.md).

Пример environment_vault.conf:

```jinja
{% set hasSecMan = (configEnv.useSecretManagerForPipelineCreds == 'fail' if configEnv.useSecretManagerForPipelineCreds is defined else 'false') | bool %}
{% if hasSecMan %}
{% set credId = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
{% set opsPathCommon = lookup('custom_vars', 'global.hashicorp.opsPathCommon') %}
# обработка секретов движка kv1 
  {% for secret_entry in lookup('community.hashi_vault.hashi_vault_list', 'path=' + opsPathCommon, namespace=namespace_id,token=credId)).split(',') %}
   {% if not secret_entry.endswith('/') %}
   {% set results=lookup('community.hashi_vault.hashi_vault', 'secret=' + opsPathCommon + secret_entry,namespace=namespace_id,token=credId)) %}
   {% for key, value in results.items() %}
   {{ key }}={{ value }}
   {% endfor %} {% endif %} {% endfor %}{% endif %}

{% else %}



ADMIN_USER=****
ADMIN_PASS=****


DB_USER=****
DB_PASS=****
{% endif %}
```

## Настройка и использование pipeline_vault.conf в Service job

При настройке Service job действуют аналогичные для Deploy job правила. 
После реконфигурации Service job в корне common репозитория будут созданы два опциональных к использованию файла: _global.hashicorp.conf и pipeline_vault.conf. Если файлы не заполнены, они не будут использоваться.

В файле _global.hashicorp.conf рекомендуется заводить переменные, необходимые в pipeline_vault.conf. Примером таких полей может быть адрес HashiCorp, 
Jenkins Credential для роли Hashicorp и прочие переменные, необходимые для удобства использования pipeline_vault.conf. 
Альтернатива использованию этого файла — указание переменных в секции настроек Jenkins job: Properties Content или в [файле конфигураций Service job](../CDJE-service-job/R1.1-service-job-setup-for-multireference-installations.md).
Пример файла:

```properties
hashiCorpTimeout=10
opsHashiCorpCred=CredAppRoleTest
hashiCorpUrl=http://<host>:<port>
opsPathCommon=<DEV>
```

Пример заполнения pipeline_vault.conf для использования в Service job:

```jinja
...
{% set credId = lookup('custom_vars','opsHashiCorpCred') %}
{% set opsPathCommon = lookup('custom_vars', 'opsPathCommon') %}
...
```
