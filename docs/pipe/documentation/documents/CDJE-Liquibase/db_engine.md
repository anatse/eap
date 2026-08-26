# Типовые подходы к размещению и использованию чувствительных данных БД (Hashicorp Database secrets engine)

Рассмотрим пример конфигурации: есть дистрибутив со скриптами модели БД **package/db/db.zip** и содержанием файла **distrib.yaml**.

```yaml
dbscripts:
   - file: "package/db/db.zip"
     url: "{{ lookup('vars', 'jdbc.db.url') }}"
     schema: "<Прикладная схема хранения>"
     username: "{{ lookup('vars', 'jdbc.db.user') }}"
     password: "{{ lookup('vars', 'jdbc.db.password') }}"
```

В репозитории common необходимо задать значения `placeholder` **jdbc.db.url**, **jdbc.db.user**, **jdbc.db.password**.

Поскольку **jdbc.db.url** не содержит чувствительные данные, возможно расположение в репозитории файла **ansible/common.conf.yml**.   

## Размещение чувствительных данных в репозитории common

На усмотрение администратора возможны следующие способы размещения чувствительных данных (при использовании):
- в [ansible/_passwords.conf](#размещение-чувствительных-данных-в-ansible_passwordsconf);
- в [pipeline_vault.conf / environment_vault.conf](#размещение-чувствительных-данных-в-pipeline_vaultconfenvironment_vaultconf);
- в [Hashicorp Vault](#размещение-чувствительных-данных-в-hashicorp-vault).


### Размещение чувствительных данных в ansible/_passwords.conf

1. Добавьте в файл **_passwords_d.conf** записи:

```properties
jdbc.db.user=<логин от БД>
jdbc.db.password=<пароль от БД>
```

:::{warning}
Начиная с версии 1.7.3 продукта Platform V DevOps Tools (DOT), файл **_passwords.conf** признан устаревшим. Вместо него используйте файл
**pipeline_vault.conf** / **environment_vault.conf**.
:::

2. Далее файл необходимо зашифровать, используя команду:

`openssl enc -aes-256-cbc -md md5 -salt -in _passwords_d.conf -out _passwords.conf`

3. Пароль шифрования разместите в Jenkins credentials типа `SecretString`, указав в **environment.json** в блоке `credentials` параметр `openshiftOpsPasswordsCred` со значением Jenkins ID Credentials.

Подробнее об этом можно прочитать в разделе [Настройка приложения](../user-guide/settings.md)

4. Внесите изменения в репозиторий **common**.

:::{warning}
Не размещайте чувствительные данные в открытом виде.

Не добавляйте файл **_passwords_d.conf** в репозиторий **common**.

Файл **_passwords.conf** обязательно должен быть зашифрован. 
:::

### Размещение чувствительных данных в pipeline_vault.conf/environment_vault.conf 

Данные файлы размещаются на одном уровне с папкой **ansible** или **hosts**.

:::{attention}
Далее в примерах везде будет использоваться файл **environment_vault.conf**. 
:::

1. Добавьте в файл **environment_vault.conf** записи:

```properties
jdbc.db.user=<логин от БД>
jdbc.db.password=<пароль от БД>
```

2. Далее файл необходимо зашифровать, используя команду:

`ansible-vault encrypt environment_vault.conf`

3. Пароль шифрования разместите в Jenkins credentials типа `SecretString`, указав в **environment.json** в блоке `credentials` параметр `vaultConfFilesCred` со значением Jenkins ID Credentials.

:::{warning}
Для файлов **pipeline_vault.conf** / **environment_vault.conf** наличие параметра `credentials.vaultConfFilesCred` не обязательно. 
Поскольку файл не всегда может содержать чувствительные данные, файлы **pipeline_vault.conf** / **environment_vault.conf** могут быть не зашифрованы.
:::

:::{important}
Значения паролей из **_passwords.conf**, **pipeline_vault.conf** /**environment_vault.conf** и других источников не должны содержать конструкции Jinja2 типа `{{ { {% %}`, пробелы и спецсимволы `\`, `/`, `=`, `"`, `'`, `$`.
:::

### Использование Hashicorp Database secrets engine для развертывания модели БД

Чтобы воспользоваться `Hashicorp Database secrets engine` в DOT, необходимо использовать файлы
**environment_vault.conf** и **pipeline_vault.conf**, который выступает в роли шаблона и формирует хранилища секретов
в окружении DOT (подробнее об этом в разделе [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md)).

:::{attention}
Содержимое дистрибутива, а также параметры, объявленные в **distrib.yaml/dbscritps**, не изменяются.
Все настройки по получению логина и пароля от СУБД осуществляются в репозитории **common** в файлах **environment_vault.conf**
и **pipeline_vault.conf**.
:::

#### Размещение чувствительных данных в Hashicorp Vault

Необходимо произвести предварительные настройки DOT, подробнее об этом в [Инструкции по интеграции с HashiCorp Vault](../CDJE-hashicorp-integration/index.md).

Далее в файле **pipeline_vault.conf** / **environment_vault.conf** необходимо разместить шаблон Jinja2 и воспользоваться плагином **community.hashi_vault.hashi_vault**.

##### Формирование секретов из DB Engine

Пример шаблона в файле **environment_vault.conf**:

:::{attention}
Подробнее об обращении к `global` из файла **_global.hashicorp.conf** можно прочитать в разделе [Конфигурационный файл для HashiCorp Vault](../CDJE-hashicorp-integration/store.md#конфигурационный-файл-для-hashicorp-vault).
:::

```jinja
// Обращение к токену только через переменную: т.к global.hashicorp.opsHashiCorpCred -> ссылается на переменную токена -> jenkinsCred 
{% set cred_id = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %} 

// Пример создания переменной 
{% set namespace_id = lookup('custom_vars','global.hashicorp.opsHashiCorpNamespace') %}

{% DbEnine =  lookup('community.hashi_vault.hashi_vault', 'secret='+ lookup('custom_vars', 'global.hashicorp.opsPathDB') +'/'+'role-pangolin-alone-1-master.solution-qadevopstools-secman_test_db_user',namespace=namespace_id, token= lookup('custom_vars', cred_id)) %}

jdbc.db.user=DbEnine['username'] }}
jdbc.db.password=DbEnine['password'] }}
```

##### Формирование секретов из KV Engine 

Пример шаблона в файле **environment_vault.conf**:

```jinja
// Обращение к токену только через переменную: т.к global.hashicorp.infraHashiCorpCred -> ссылается на переменную токена -> jenkinsCred 
{% set cred_id = lookup('custom_vars','global.hashicorp.infraHashiCorpCred') %}

// Пример создания переменной 
{% set namespace_id = lookup('custom_vars','global.hashicorp.infraHashiCorpNamespace') %}

// lookup('custom_vars', 'global.hashicorp.infraPathCommon') + 'db.user' — содержит путь до секрета в KV Engine, сам секрет содержит поля jdbc.db.user, jdbc.db.password
{% set results=lookup('community.hashi_vault.hashi_vault', 'secret=' + lookup('custom_vars', 'global.hashicorp.infraPathCommon') + 'db.user', namespace=namespace_id, token=lookup('custom_vars', cred_id)) %}

jdbc.db.user={{results['jdbc.db.user']}}
jdbc.db.password={{results['jdbc.db.password']}}
```
:::{attention}
Подробнее о файле environment_vault.conf можно прочитать в разделе [Работа с целевыми хранилищами секретов](../CDJE-hashicorp-integration/store.md).
:::
