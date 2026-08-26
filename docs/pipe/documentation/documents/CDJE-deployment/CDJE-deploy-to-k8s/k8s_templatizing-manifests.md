# Шаблонизация манифестов

Шаблонизация манифестов выполняется с помощью `jinja2`.

:::{warning}
Инструкции по разработке шаблонов, предусматривающих загрузку файлов, а не обращение к параметрам, описаны в смежных разделах документации.
:::

## Загрузка файлов в манифесты

Для загрузки файлов в манифесты, внутри **configmaps** по пути `openshift/**/configmaps` для OpenShift можно на файлы внутри **workspace** сборки:

```yaml
kind: ConfigMap
data:
    <имя_файла>: |
        {{ lookup('file', <путь_до_файла>) | indent(width=8, indentfirst=False) }}
```

:::{important}
Фильтр `indent` необходим для соблюдения правильного отступа слева (например, 8 пробелов). Команда должна самостоятельно определить необходимое количество пробелов, чтобы yml-файл оставался валидным и сохранял нужную структуру при шаблонизации (количество пробелов должно соответствовать отступу перед вызовом команды, например, перед `{{ lookup(...) }}`).
:::

Для загрузки необходимо изменить содержимое, заключенное внутри символов `< >`, а также корректно задать значение параметра `indent`.

> configCommon.currentName — путь до корня common внутри workspace.

> configFp.path — путь до корня репозитория приложения внутри workspace.

:::{important}
Указывать пути явно в config-файлах не требуется.
:::

## Загрузка паролей и сертификатов среды в Secret

### Общие правила

Допустимо размещать секреты (в виде yaml-конфигураций, `kind: Secret`) в следующих местах дистрибутива:

| Путь к файлу секретов                                        | Описание файла                                                                                                                                                  |
| ------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `conf/openshift/secrets/<имя_файла>.yaml`                    | Файлы секретов из этой директории будут развернуты в рамках этапа "**OPENSHIFT_DEPLOY**", независимо от указанных настроек в файле **_subsystems_**             |
| `conf/openshift/{EXAMPLE_APP_NAME}/secrets/<имя_файла>.yaml` | Файлы секретов из этой директории будут развернуты в рамках этапа "**OPENSHIFT_DEPLOY**" в двух случаях:                                                        |
|                                                              | 1. Если у выбранного приложения в файле _subsystems_ отсутствует поле `app_name`                                                                                |
|                                                              | 2. Если у выбранного приложения в файле _subsystems_ в поле `app_name` указано `{EXAMPLE_APP_NAME}`                                                             |
| `conf/openshift/istio/secrets/`                              | Файлы секретов из этой директории будут развернуты в рамках этапа "**OPENSHIFT_INGRESS_EGRESS_DEPLOY**", независимо от указанных настроек в файле _subsystems_  |
| `conf/openshift/{EXAMPLE_APP_NAME}/istio/secrets/`           | Файлы секретов из этой директории будут развернуты в рамках этапа "**OPENSHIFT_INGRESS_EGRESS_DEPLOY**" в двух случаях:                                         |
|                                                              | 1. Если у выбранного приложения в файле _subsystems_ отсутствует поле `app_name`                                                                                |
|                                                              | 2. Если у выбранного приложения в файле _subsystems_ в поле `app_name` указано `{EXAMPLE_APP_NAME}`                                                             |

На момент развертывания, если имя **secret** не будет содержать `${distrib.release.version}` в окончании, то версия релиза **НЕ** будет добавлена автоматически к имени создаваемого секрета.

:::{warning}
Все нижеописанные механизмы выполняются пайплайном только для шаблонов, размещенных в указанных выше директориях. В других директориях данные механизмы не работоспособны (сделано для безопасности).
:::

:::{important}
Пароли из файла  **_passwords.conf** могут быть перенесены в OpenShift двумя способами:
1. Шаблон с Jasypt.
2. Секция `secrets` в файле [distrib.yml](../../CDJE-developers-config-files/config-files-distrib.md)
Предусмотрена возможность использования разных ключей для сертификатов и паролей. При работе с плагинами jks, pack_jks существует опциональный параметр `key_password_variable_name`, использующийся для доступа к паролю ключа (по аналогии с `password_variable_name` необходимо использовать переменную для доступа к паролю).
:::

### Доступные системные параметры пайплайна

+ _configFp.currentName_ — директория репозитория приложения;
+ _configCommon.currentName_ — директория репозитория Common.

### Загрузка файлов в Secret

Для загрузки можно указать в yaml-файле: `{{ lookup('binto64', configCommon.currentName + '/' + lookup('custom_vars','<имя параметра из conf-файлов, в котором указан относительный путь до файла, расположенного в common репозитории>')) }}`

**Например:**

```yaml
kind: Secret
apiVersion: v1
metadata:
  name: example.jks
type: Opaque
data:
  example.jks: >-
    {{ lookup('binto64', configCommon.currentName + '/' + lookup('custom_vars','ufs-report.ott.cert.store.path')) }}
```

### Загрузка сертификатов в Secret

#### Извлечение сертификатов из хранилища

Плагин **jks** принимает два или три параметра, возвращает файл сертификата в виде **base64** строки:

| Задача                                                                                | Параметры                                                                                                                                                                                                                                                            |
| ------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Извлечение приватного ключа из JKS файла                                              | `{{ lookup('jks', путь_до_jks_файла, password_variable_name=`**`<название_переменной_с_паролем(не сам пароль)>`**`, alias=`**`<alias_сертификата>`**`, type='key'` ) }}`                                                                                             |
| Извлечение приватного ключа из JKS файла в DER PKCS8 формате                          | `{{ lookup('jks', путь_до_jks_файла, password_variable_name=`**`<название_переменной_с_паролем(не сам пароль)>`**`, alias=`**`<alias_сертификата>`**`, type='key', key_output_format='der' ) }}`                                                                     |
| Извлечение приватного ключа из JKS файла с использованием отдельного пароля для ключа | `{{ lookup('jks', путь_до_jks_файла, password_variable_name=`**`<название_переменной_с_паролем(не сам пароль)>`**`, key_password_variable_name=`**`<название_переменной_с_паролем_для_ключа(не сам пароль)>`**`, alias=`**`<alias_сертификата>`**`, type='key' ) }}` |
| Извлечение сертификата                                                                | `{{ lookup('jks', путь_до_jks_файла, password_variable_name=`**`<название_переменной_с_паролем(не сам пароль)>`**`, alias=`**`<alias_сертификата>`**`, type='certificate' ) }}`                                                                                      |

**Примеры шаблонов:**

1. Для *kubernetes.io/tls*: 

    ```yaml
    kind: Secret
    apiVersion: v1
    metadata:
      name: ingressgateway-certs
    type: kubernetes.io/tls
    data:
       tls.crt: >-
          {{ lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars',''startmanager.ssl.ose.ingressCertAlias''), type='certificate') }}
       tls.key: >-
          {{ lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), type='key') }}
    ```

2. Для **Opaque**:

    ```yaml
    kind: Secret
    apiVersion: v1
    metadata:
      name: ingressgateway-ca-certs
    type: Opaque
    data:
      root.crt: >-
        {{ lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.rootCertAlias'), type='certificate') }}
    ```
   
#### Генерация хранилища jks из сертификатов

```yaml
{{ lookup('pack_jks', alias=lookup('custom_vars','имя переменной из conf-файла, в которой хранится alias сертификата, и он же alias приватного ключа'), root_alias=lookup('custom_vars','имя переменной из conf-файла, в которой хранится alias корневого сертификата'), password_variable_name=lookup('custom_vars','имя переменной из conf-файла, в которой хранится имя переменной с паролем для хранилища'), cert_64=<переменная в которой base64 строка сертификата>, key_64=<ключа>, root_64=<корневого сертификата>) }}
```

Альтернативный запуск, позволяющий формировать один `jks` из множества пар `cert + key` и `root_cert`:

```yaml
{{ lookup('pack_jks', jks_content_list=content_list, password_variable_name=lookup('custom_vars','имя переменной из conf-файла, в которой хранится имя переменной с паролем для хранилища')) }}
```

Где `content_list` — список, который может содержать в себе множество `maps` двух типов:

1. ```yaml
     {"cert": <переменная, в которой base64 строка сертификата>, "key": <переменная, в которой base64 строка ключа>, "key_password": <название переменной для доступа к паролю ключа>, "alias": <переменная с alias для сертификата и ключа>}
   ```
2. ```yaml
     {"cert": <переменная, в которой base64 строка корневого сертификата>, "alias": <переменная с alias для корневого сертификата>}
   ```

**Пример использования:**

```yaml+jinja
# Извлечение необходимых сертификатов из хранилища с помощью lookup jks
{% set root_64 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.rootCertAlias'), type='certificate') %}
{% set cert_64 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), type='certificate') %}
{% set key_64 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), type='key') %}
 
kind: Secret
apiVersion: v1
metadata:
  name: example.jks
type: Opaque
data:
# Генерация из сертификатов нового хранилища
  example.jks: >-
    {{ lookup('pack_jks', alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), root_alias=lookup('custom_vars','startmanager.ssl.ose.rootCertAlias'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), cert_64=cert_64, key_64=key_64, root_64=root_64) }}
```

Пример использования с применением специального пароля для ключа:

```yaml+jinja
# Получение пароля для ключа
{% key_Password=lookup('custom_vars' 'startmanager.ssl.ose.ingressKeyPass') %}

# Извлечение нужных сертификатов из хранилища с помощью lookup JKS
{% set root_64 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.rootCertAlias'), type='certificate') %}
{% set cert_64 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), type='certificate') %}
{% set key_64 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), key_password_variable_name=key_Password, password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), type='key') %}

kind: Secret
apiVersion: v1
metadata:
name: example.jks
type: Opaque
data:
# Генерация из сертификатов новое хранилище
example.jks: >-
{{ lookup('pack_jks', alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), root_alias=lookup('custom_vars','startmanager.ssl.ose.rootCertAlias'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), key_password_variable_name=key_Password, cert_64=cert_64, key_64=key_64, root_64=root_64) }}
```

**Пример альтернативного использования через `jks_content_list`:**

```yaml+jinja
# Извлечение необходимых сертификатов из хранилища с помощью lookup JKS
{% set root_64_1 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.rootCertAlias'), type='certificate') %}
{% set cert_64_1 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), type='certificate') %}
{% set key_64_1 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), type='key') %}
  
{% set root_64_2 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.AnotherRootCertAlias'), type='certificate') %}
{% set cert_64_2 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.AnotherIngressCertAlias'), type='certificate') %}
{% set key_64_2 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.AnotherIngressCertAlias'), type='key') %}
  
# Формирование массива из заданных сертификатов и ключей
{% set jks_content = [{"cert": cert_64_1, "key": key_64_1, "alias": "test1"}, {"cert": root_64_1, "alias": "root_1"}, {"cert": cert_64_2, "key": key_64_2, "alias": "test2"}, {"cert": root_64_2, "alias": "root_2"}] %}
  
kind: Secret
apiVersion: v1
metadata:
  name: example.jks
type: Opaque
data:
  example.jks: >-
    {{ lookup('pack_jks', jks_content_list=jks_content, password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass')) }}
```

**Пример альтернативного использования через `jks_content_list`с применением специального пароля для ключа:**

```yaml+jinja
# Получение пароля для ключа
{% key_Password=lookup('custom_vars' 'startmanager.ssl.ose.ingressKeyPass') %}

# Извлечение необходимых сертификатов из хранилища с помощью lookup JKS
{% set root_64_1 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.rootCertAlias'), type='certificate') %}
{% set cert_64_1 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), key_password_variable_name: key_Password, alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), type='certificate') %}
{% set key_64_1 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.ingressCertAlias'), type='key') %}
  
{% set root_64_2 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.AnotherRootCertAlias'), type='certificate') %}
{% set cert_64_2 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.AnotherIngressCertAlias'), type='certificate') %}
{% set key_64_2 = lookup('jks', configCommon.currentName + '/' + lookup('custom_vars','startmanager.ssl.ose.ingressJKSPath'), password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass'), alias=lookup('custom_vars','startmanager.ssl.ose.AnotherIngressCertAlias'), type='key') %}
  
# Формирование массива из заданных сертификатов и ключей
{% set jks_content = [{"cert": cert_64_1, "key": key_64_1, "key_password_variable_name": key_Password, "alias": "test1"}, {"cert": root_64_1, "alias": "root_1"}, {"cert": cert_64_2, "key": key_64_2, "alias": "test2"}, {"cert": root_64_2, "alias": "root_2"}] %}
  
kind: Secret
apiVersion: v1
metadata:
  name: example.jks
type: Opaque
data:
  example.jks: >-
    {{ lookup('pack_jks', jks_content_list=jks_content, password_variable_name=lookup('custom_vars','startmanager.ssl.ose.ingressCertPass')) }}
```

#### Пример: Загрузка цепочки сертификатов (работа с несколькими сертификатами по списку, например, когда несколько УЦ)

В случае когда необходимо загрузить цепочку сертификатов, необходимо написать следующий шаблон:

```yaml+jinja
{% set root_list = [] %}
  # Получение списка alias сертификатов из параметров среды (в данном случае из стендозависимого параметра egressRootCertAlias или ssl.ose.istio.keyStore.RootCertAlias)
  {% set root_alises = egressRootCertAlias | default(lookup('custom_vars','ssl.ose.istio.keyStore.RootCertAlias')) %}
  # Получение пути до файла jks хранилища сертификатов (в данном случае из стендозависимого параметра egressKeyStoreFile или ssl.ose.istio.keyStore.egress.KeyStoreFromFile)
  {% set key_store_file = egressKeyStoreFile | default(lookup('custom_vars','ssl.ose.istio.keyStore.egress.KeyStoreFromFile')) %}
  # Получение имя переменой в которой задан пароль от хранилища (в данном случае из стендозависимого параметра egressKeyStorePass или ssl.ose.istio.keyStore.egress.password)
  {% set key_store_pass_var_name = egressKeyStorePass | default(lookup('custom_vars','ssl.ose.istio.keyStore.egress.password')) %}
  
# Получение из хранилища все сертификаты по списку aliases и размещение их значений в новой переменной root_list
{% for root_alias in root_alises.split(',') %}
  {% set root = lookup('jks', configCommon.currentName + '/' + key_store_file, password_variable_name=key_store_pass_var_name, alias=root_alias, type='certificate')| b64decode %}
  {{ root_list.append(root) }}
{% endfor %}
  
kind: Secret
type: Opaque
apiVersion: v1
metadata:
  name: egress.ca.jks.${distrib.release.version}
data:
  root.crt: >-
    {{ root_list | join('\r\n')| b64encode }}
```

### Загрузка паролей из _passwords.conf в secret с использованием Jasypt

Для шифрования значений в **Secret** можно использовать плагин Jasypt. При этом значения отобраны не из файлов __passwords.conf_ и _secret.yml_, а будут зашифрованы с помощью Jasypt и сконвертированы в **base64**. При шифровании используются параметры (предопределенные в плагине, без другой возможности их изменить):

+ `algorithm = "PBEWithHMACSHA512AndAES_256"`
+ `iterations = 1000`

Пример шаблона манифеста **secret**:

```yaml+jinja
# Генерация случайного ключа
{% set jasypt_key = lookup('password', '/dev/null length=15 chars=ascii_letters') %}

# Описание списка паролей, которые нужно загрузить из passwords.conf
{% set pwd_names_array = ["password.variable.name1","password.variable.name2"] %}

# Поиск имен паролей по паттерну, которые нужно загрузить из passwords.conf
{% set names_array_by_pattern = query('secret_names', pattern='another.password.variable*') %}

# Объединение списков паролей
{% set final_names_array = pwd_names_array + names_array_by_pattern %}

kind: Secret
apiVersion: v1
metadata:
  name: example-secret
type: Opaque
data:
  jasypt_key: {{ jasypt_key | b64encode }}
  {% for var_name in final_names_array %}
  {{var_name}}: {{ lookup('jasypt', password_variable_name=var_name, jasypt_key=jasypt_key) | b64encode }}
  {% endfor %}
```

### Загрузка паролей из _passwords.conf в Secret через distrib.yml

Для генерации **Secret** манифеста средствами пайплайна в файле _distrib.yml_ необходимо добавить список необходимых для используемого приложения ключей из файла **__password.conf_** (расположенный в репозитории **common** глобальных настроек среды).

+ **Добавление секретов для сервиса**

    Пример формата в файле **_distrib.yml_**:

    ```yaml
    secrets: [
      "jdbc.value.user", "jdbc.value.password",
    ]
    ```

    :::{note}
    Пайплайн во время развертывания **depl** части (название сценария в Jenkins job: **OPENSHIFT_DEPLOY**) в Kubernetes/OpensShift может создать secret-файл с именем `secret-fpi_name.distrib.release.version`.
    Это регулируется параметром из файла _distrib.yml_:
    ```yaml
    pipeline-extras:
        deploy-common-secrets: false
    ```
    :::

+ **Добавление секретов для Istio**

  Пайплайн в рамках развертывания **Istio** (название сценария в Jenkins job: **OPENSHIFT_INGRESS_EGRESS_DEPLOY**) может создать secret с именем `istio-secret-<fpi_name>.distrib.release.version`. Для этого в файле **_distrib.yml_** необходимо задать секцию `istio-secrets`.

  Пример формата в файле **_distrib.yml_** :

    ```yaml
    istio-secrets: [
      "jdbc.value.user", "jdbc.value.password",
    ]
    ```
  
## Преобразование conf файлов в СonfigMap

Преобразование conf-файлов в СonfigMap: 

+ Например, в *distrib.yml*:

    ```yaml
    pipeline-extras:
    ...
       deploy-common-configmaps: false
    ```

+ Пример шаблона загрузки conf-файла из репозитория среды в ConfigMap: 

    ```yaml+jinja
    apiVersion: "v1"
    kind: "ConfigMap"
    metadata:
      name: "<имя configmap>"
    data:
      {% set conf_keys = query('keys_from_conf', configFp.currentName + '/conf/config/parameters/<имя conf файла>') %}
      {% for key in conf_keys %}
      {{ key }}: '{% if lookup('custom_vars', key) in [true,false,"true","false"] %}{{ lookup('custom_vars', key) | string | lower }}{% else %}{{ lookup('custom_vars', key) }}{% endif %}'
      {% endfor %}
    ```

+ **Пример результата исполнения шаблона:**

    ```yaml
    apiVersion: "v1"
    kind: "ConfigMap"
    metadata:
      name: "<имя configmap>"
    data:
      startManager.ose.ingress.ott.module.id: <...>
      startManager.ose.ingress.ott.service.cert.alias: ott-service
      startManager.ose.ingress.ott.trustStorePath: /mnt/secrets/ott.jks
      startManager.ose.istio.control-plane-project: <...>
      startManager.ose.istio.egress.common.internal-port: <...>
      startManager.ose.istio.egress.deployment.spec.replicas: 1
      startManager.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.cpu: 600m
      startManager.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.memory: 1024Mi
      startManager.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.cpu: 600m
      startManager.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.memory: 1024Mi
      startManager.ose.istio.egress.se.tcp.db.number: 1521
      startManager.ose.istio.egress.se.tcp.kafka.number: 9092
      startManager.ose.istio.envoy-image: <...>
      startManager.ose.istio.ingress.common.internal-port: <...>
      startManager.ose.istio.ingress.deployment.spec.replicas: 1
      startManager.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.cpu: 600m
      startManager.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.memory: 1024Mi
      startManager.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.cpu: 600m
      startManager.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.memory: 1024Mi
      startManager.ose.istio.ingress.route.spec.host.http.appFQDN: ufs-startmanager-http-unver-test.apps.<host>
      startManager.ose.istio.ingress.route.spec.host.https.appFQDN: ufs-startmanager-unver-test.apps.<host>
    ```

## Дополнительно 

### Использование собственных макросов через директиву import

Для использования собственных макросов через директиву **import** необходимо в дистрибутиве создать директорию под названием **macros_and_templates**, в ней создать файл с необходимым содержимым (например, несколькими макросами).

Далее можно будет в любом необходимом файле, попадающем под шаблонизацию, использовать конструкции вида — `{% import 'forms.html' as forms %}`, для того чтобы иметь возможность пользоваться заранее приготовленной в этом файле `jinja` логикой.

### Экранирование заглушек $\{\} и \{\{ \}\} при шаблонизации манифестов OpenShift

В случае когда необходимо добавить `${}` и `{{ }}`, как есть, например, в манифесте OpenShift, то необходимо искусственно разделить плейсхолдер на составляющие, чтобы шаблонизация не определяла это как переменную:

1. Экранирование для `${}`:
    + Было → `mykey: ${value}`
    + Стало → `mykey: {{'$'+'{'+'value'+'}'}}`

2. Экранирование для `{{ }}`:

   В данном случае единственным вариантом является отключение `postCheck` на этапе развертывания в OpenShift:

   + `openShiftPostCheck: "false"` — для отключения на развертывания приклада. 
   + `postCheckConfigs: "false"`, указанный внутри секции `openshiftDeploySteps` — для отключения postcheck при развертывании **istio** конфигураций.

### Шаблонизация во время MIGRATION_FP_CONF

В случае, когда в репозиторий приложения необходимо мигрировать параметры, значения которых зависят от параметров стенда необходимо в дистрибутиве приложения, необходимо дополнительно описать шаблоны в конфигурационных файлах дистрибутива приложения.

:::{warning}
1) Для подстановки значений необходимо использовать специальные плейсхолдеры вида `$$$`, так как на шаблонизации перед миграцией будут раскрыты только они и стандартные конструкции jinja2 `{% ... %}`.

2) Во время шаблонизации перед миграцией НЕ будут раскрыты плейсхолдеры вида `$\{\}` и `\{\{ \}\}`.
:::

Пример №1 — Использование переменной среды `STAND_TYPE` для определения дополнительных параметров для конфигурационного файла:

```yaml+jinja
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.resources.requests.cpu=1000m
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.resources.requests.memory=250Mi
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.resources.limits.cpu=1000m
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.resources.limits.memory=500Mi
example_fp_name.ose.deployment.spec.replicas=1
{% if lookup('custom_vars', 'STAND_TYPE') == 'DEV' -%}
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.failureThreshold=3
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.periodSeconds=20
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.initialDelaySeconds=120
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.successThreshold=1
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.timeoutSeconds=1
{% elif lookup('custom_vars', 'STAND_TYPE') == 'PROM' %}
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.failureThreshold=2
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.periodSeconds=20
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.initialDelaySeconds=90
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.successThreshold=1
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.timeoutSeconds=1
{% else %}
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.failureThreshold=1
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.periodSeconds=10
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.initialDelaySeconds=60
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.successThreshold=1
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.timeoutSeconds=1
{% endif %}
```

Ожидаемый результат исполнения шаблона в случае, если переменная `STAND_TYPE` имеет значение `DEV`:

```
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.resources.requests.cpu=1000m
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.resources.requests.memory=250Mi
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.resources.limits.cpu=1000m
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.resources.limits.memory=500Mi
example_fp_name.ose.deployment.spec.replicas=1

example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.failureThreshold=3
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.periodSeconds=20
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.initialDelaySeconds=120
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.successThreshold=1
example_fp_name.ose.deployment.spec.template.spec.containers.example_fp_name.livenessProbe.timeoutSeconds=1
```

Пример №2 — Подстановка значений переменных в существующие параметры.
В данном случае подставляются необходимые имена кластеров из `datacenters`, описанных в **_multiClusters.json_**:

```jinja
{% set tenant_code = lookup('custom_vars', 'TENANT_CODE') | upper -%}
{% for cluster in datacenters -%}
example_fp_name.ose.deployment.$$$cluster$$$=cluster-$$$tenant_code$$$-$$$cluster$$$
{%- endfor %}
devops_test_fp.ose.deployment.spec.strategy.rollingParams.maxSurge=$$$ lookup('custom_vars','global.ufs.strategy.maxSurge') $$$
```

Ожидаемый результат исполнения шаблона в случае, если определено несколько кластеров (`vdc03`, `vdc04`, `vdc05`):

```
example_fp_name.ose.deployment.vdc03=cluster-CORE-vdc03
example_fp_name.ose.deployment.vdc04=cluster-CORE-vdc04
example_fp_name.ose.deployment.vdc05=cluster-CORE-vdc05
example_fp_name.ose.deployment.spec.strategy.rollingParams.maxSurge=0%
```

### Шаблонизация конфигурационных файлов дистрибутива при помощи параметров из custom_property.conf.yml и их последующая миграция во время выполнения MIGRATION_FP_CONF

Во время шаблонизации файлов дистрибутива параметры из файлов **_custom_property.conf.yml_** будут использоваться в следующем приоритете:
- Если в репозитории приложения уже есть **_custom_property.conf.yml_** — именно он будет взят в качестве источника переменных.
- В противном случае, будет взят **_custom_property.conf.yml_** из дистрибутива.

:::{warning}
Если при миграции значения ключей в файлах `conf/config/parameters/*.conf` не меняются, в таком случае необходимо в файле дистрибутива добавить знак `!` перед значением, чтобы значение всегда бралось из дистрибутива
:::

**Пример**

```properties
devops_test_fp.custom.property.string.param=!$$$ TEST_LOGGER_STRING_PARAM_NEW_VERSION | default("default") $$$
```

Примеры:

Дистрибутив `N1`, в котором появились новые шаблоны и новые переменные в **_custom_property.conf.yml_**.

Файл **_custom_property.conf.yml_** дистрибутива:

```yaml
TEST_LOGGER_STRUCTURE_PARAM_NEW_VERSION: {dummy_cluster: {dummy_b1: 'https://default_b1.ru', dummy_b2: 'https://default_b2.ru', dummy_b3: 'https://default_b3.ru', dummy_b4: 'https://default_b4.ru', dummy_b5: 'https://default_b5.ru', dummy_b6: 'https://default_b6.ru', dummy_b7: 'https://default_b7.ru'}}
TEST_LOGGER_SELECTED_BLOCKS_OLD_VERSION: dummy_b1,dummy_b2
TEST_LOGGER_FPI_OLD_VERSION: ufs-logger
TEST_LOGGER_STRING_PARAM_NEW_VERSION: DUMMY_STRING_PARAM
```

Файл `package/conf/config/parameters/*.conf` дистрибутива:

```jinja
devops_test_fp.custom.property.string.param=$$$ TEST_LOGGER_STRING_PARAM_NEW_VERSION $$$


{% set clusters_2 = TEST_LOGGER_STRUCTURE_PARAM_NEW_VERSION | from_yaml %}
{% for cluster_2 in clusters_2 %}
{% for block_2 in clusters_2[cluster_2] %}
devops_test_fp.custom_property.$$$ cluster_2 $$$.$$$ block_2 $$$.url=$$$ TEST_LOGGER_STRUCTURE_PARAM_NEW_VERSION[cluster_2][block_2] $$$/import/url/v1
{% endfor %}
{% endfor %}
```


**Пример №1.** В репозитории приложения нет файла **_custom_property.conf.yml_**.

После миграции в репозиторий приложения придут следующие параметры:

Файл `conf/config/parameters/*.conf` репозитория приложения

```
devops_test_fp.custom.property.string.param=DUMMY_STRING_PARAM


devops_test_fp.custom_property.default_cluster.dummy_b1.url=https://default_b1.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b2.url=https://default_b2.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b3.url=https://default_b3.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b4.url=https://default_b4.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b5.url=https://default_b5.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b6.url=https://default_b6.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b7.url=https://default_b7.ru/import/url/v1
```


**Пример №2.** В репозитории приложения уже есть файл **_custom_property.conf.yml_** (например, от прошлой версии дистрибутива).

В файле **_custom_property.conf.yml_** репозитория существуют следующие переменные:

```yaml
TEST_LOGGER_SELECTED_BLOCKS_OLD_VERSION: real_b1,real_b2
TEST_LOGGER_FPI_OLD_VERSION: ufs-logger
```

Происходит миграция дистрибутива `N1` из прошлого шага.

В этом случае миграция не произойдет и шаблонизация завершится с ожидаемой ошибкой, так как в качестве источника переменных для шаблонизации попал файл из репозитория приложения.

Чтобы произошла успешная миграция, необходимо вручную удалить файл **_custom_property.conf.yml_** из репозитория приложения. В таком случае при следующем запуске сценария `MIGRATION_FP_CONF` в шаблонизации будет использован **_custom_property.conf.yml_** дистрибутива.

Для того чтобы не приходилось зачищать репозиторий при попытке установить новую версию дистрибутива, предлагается использовать `default` значения в шаблонах.



**Пример №3.** В репозитории приложения уже есть файл **_custom_property.conf.yml_** и в шаблонах дистрибутива используются `default-значения`.

1. Дистрибутив `N2` в котором появились новые шаблоны(c `default` значениями) и новые переменные в **_custom_property.conf.yml_**.

Файл `package/conf/config/parameters/*.conf` дистрибутива:

```jinja
devops_test_fp.custom.property.string.param=!$$$ TEST_LOGGER_STRING_PARAM_NEW_VERSION | default("default") $$$

{% set DEFAULT_LOGGER_BLOCKS = {'default_cluster': {'dummy_b1': 'https://default_b1.ru', 'dummy_b2': 'https://default_b2.ru', 'dummy_b3': 'https://default_b3.ru', 'dummy_b4': 'https://default_b4.ru', 'dummy_b5': 'https://default_b5.ru', 'dummy_b6': 'https://default_b6.ru', 'dummy_b7': 'https://default_b7.ru'}} %}

{% set TEST_LOGGER_STRUCTURE_PARAM_NEW_VERSION = TEST_LOGGER_STRUCTURE_PARAM_NEW_VERSION | default(DEFAULT_LOGGER_BLOCKS) %}

{% set clusters_2 = TEST_LOGGER_STRUCTURE_PARAM_NEW_VERSION | from_yaml %}
{% for cluster_2 in clusters_2 %}
{% for block_2 in clusters_2[cluster_2] %}
devops_test_fp.custom_property.$$$ cluster_2 $$$.$$$ block_2 $$$.url=$$$ TEST_LOGGER_STRUCTURE_PARAM_NEW_VERSION[cluster_2][block_2] $$$/import/url/v1
{% endfor %}
{% endfor %}
```

2. После миграции данного дистрибутива в репозиторий приложения, в котором уже был смигрирован **_custom_property.conf.yml_**, шаблонизация не завершится с ошибкой, а в файл `package/conf/config/parameters/*.conf` дистрибутива придет следующее:

```
devops_test_fp.custom.property.string.param=DUMMY_STRING_PARAM


devops_test_fp.custom_property.default_cluster.dummy_b1.url=https://default_b1.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b2.url=https://default_b2.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b3.url=https://default_b3.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b4.url=https://default_b4.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b5.url=https://default_b5.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b6.url=https://default_b6.ru/import/url/v1

devops_test_fp.custom_property.default_cluster.dummy_b7.url=https://default_b7.ru/import/url/v1
```

3. В файл **_custom_property.conf.yml_** придут новые значения:

```yaml
TEST_LOGGER_STRUCTURE_PARAM_NEW_VERSION: {dummy_cluster: {dummy_b1: 'https://default_b1.ru', dummy_b2: 'https://default_b2.ru', dummy_b3: 'https://default_b3.ru', dummy_b4: 'https://default_b4.ru', dummy_b5: 'https://default_b5.ru', dummy_b6: 'https://default_b6.ru', dummy_b7: 'https://default_b7.ru'}}
TEST_LOGGER_SELECTED_BLOCKS_OLD_VERSION: dummy_b1,dummy_b2
TEST_LOGGER_FPI_OLD_VERSION: ufs-logger
TEST_LOGGER_STRING_PARAM_NEW_VERSION: DUMMY_STRING_PARAM
```

4. После того как администратор стенда заполнит смигрированный файл **_custom_property.conf.yml_** нужными значениями, необходимо вновь запустить сценарий `MIGRATION_FP_CONF`.

Заполненный файл **_custom_property.conf.yml_**:

```yaml
TEST_LOGGER_STRUCTURE_PARAM_NEW_VERSION: {skolkovo: {real_b1: 'https://<b1>', real_b2: 'https://<b2>', real_b3: 'https://<b3>', real_b4: 'https://<b4>', real_b5: 'https://<b5>', real_b6: 'https://<b6>', real_b7: 'https://<b7>'}, megacod: {real_b1: 'https://<b1>', real_b2: 'https://<b2>', real_b3: 'https://<b3>', real_b4: 'https://<b4>', real_b5: 'https://<b5>', real_b6: 'https://<b6>', real_b7: 'https://<b7>'}}
TEST_LOGGER_SELECTED_BLOCKS_OLD_VERSION: real_b1,real_b2
TEST_LOGGER_FPI_OLD_VERSION: ufs-logger
TEST_LOGGER_STRING_PARAM_NEW_VERSION: REAL_ADMIIN_VALUE_STRING_PARAM
```

5. Файл `conf/config/parameters/*.conf` после повторной миграции.

```
devops_test_fp.custom.property.string.param=REAL_ADMIIN_VALUE_STRING_PARAM


devops_test_fp.custom_property.skolkovo.real_b1.url=https://<b1>/import/url/v1

devops_test_fp.custom_property.skolkovo.real_b2.url=https://<b2>/import/url/v1

devops_test_fp.custom_property.skolkovo.real_b3.url=https://<b3>/import/url/v1

devops_test_fp.custom_property.skolkovo.real_b4.url=https://<b4>/import/url/v1

devops_test_fp.custom_property.skolkovo.real_b5.url=https://<b5>/import/url/v1

devops_test_fp.custom_property.skolkovo.real_b6.url=https://<b6>/import/url/v1

devops_test_fp.custom_property.skolkovo.real_b7.url=https://<b7>/import/url/v1



devops_test_fp.custom_property.megacod.real_b1.url=https://<b1>/import/url/v1

devops_test_fp.custom_property.megacod.real_b2.url=https://<b2>/import/url/v1

devops_test_fp.custom_property.megacod.real_b3.url=https://<b3>/import/url/v1

devops_test_fp.custom_property.megacod.real_b4.url=https://<b4>/import/url/v1

devops_test_fp.custom_property.megacod.real_b5.url=https://<b5>/import/url/v1

devops_test_fp.custom_property.megacod.real_b6.url=https://<b6>/import/url/v1

devops_test_fp.custom_property.megacod.real_b7.url=https://<b7>/import/url/v1
```

### Использование переменной `datacenters` для шаблонизации манифестов при различных стратегиях запуска Deploy job

В зависимости от стратегии развертывания, выбранной в параметре "Тип развертывания" в UI Jenkins для Deploy job, содержимое параметра `datacenters`, доступного в шаблонизации, будет отличаться. 

Если используется стратегия развертывания `установка в Kubernetes/OpenShift с покластерной выгрузкой в Реестр сервисов/APIM` или `плавное развертывание в Kubernetes/OpenShift с параметрами выбранных кластеров`,
файл **_multiClusters.json_** репозитория стенда будет отфильтрован, и в объекте `datacenters` этого файла останутся только объекты-кластеры, соответствующие указанным в параметре `OSE_CLUSTERS` Deploy job.

:::{warning}
При выборе других стратегий развертывания фильтрация **_multiClusters.json_** не производится.
:::

#### Пример

Исходный файл **_multiClusters.json_**:

```json
"datacenters": {
  "clusterN": {
    /* ... */
  },
  "clusterM": {
    /* ... */
  }
}
```

Deploy job запускается со следующими параметрами:
- `Тип развертывания` -> `установка в Kubernetes/OpenShift с покластерной выгрузкой в Реестр сервисов/APIM`;
- `OSE_CLUSTERS` -> `clusterN`

В результате работы Jenkins job будет произведена фильтрация файла **_multiClusters.json_**, и в нем останется только `clusterN`:

```json
"datacenters": {
  "clusterN": {
    /* ... */
  }
}
```
   
При этом в запусках шаблонизации не будет доступно обращение к переменным через `{{ datacenters['clusterM'] }}`, так как его больше не существует.
