
# Универсальный загрузчик

## Требования к сервису

**Для сервиса, в который предполагается загружать данные, предъявляются следующие требования:**

- Загрузка данных **должна** осуществляться с использованием REST API.
- За один запрос сервис **должен** принимать только один файл. Запрещено использовать передачу данных в формате form-data. Данные должны передаваться в теле запроса без дополнительной информации.  
Если нужно разделить данные по файлам, то можно объединить несколько файлов в один используя шаблон:
```
  {
  "file1": "{{ lookup('template', 'file1.xml.j2') | b64encode }}",
  "file2": "{{ lookup('template', 'file2.md.j2') | b64encode }}"
  } 
```
- Операция импорта **должна** быть идемпотентна. Повторная отправка данных не должна приводить к ошибкам и изменять состояние уже загруженных данных.
- Сервис **должен** реализовать проверку формата данных.
- Сервис **должен** реализовать логическую проверку данных.
- Ответ сервиса импорта **должен** соответствовать формату:
    - contentType: text/plain
    - charset: utf-8
    - сервис должен использовать следующие коды ответа в зависимости от результата:

| Код ответа | Результат импорта | Тело ответа |
| --- | --- | --- |
| 201 | Данные успешно импортированы | нет |
| 208 | Повторная загрузка данных | нет |
| 400 | Ошибка в формате данных | В теле ответа описание ошибки для отображения администратору |
| 401 | Не пройдена авторизация | нет |
| 422 | Логическая ошибка в данных | В теле ответа описание ошибки для отображения администратору |

- Необходимо реализовать загрузку в режиме dry-run – когда выполняются все этапы загрузки включая проверки, но данные не сохраняются. Режим dry-run должен активироваться при получении в запросе заголовка: **X-Dry-Run: True**
- Сервис импорта не должен зависеть от наличия данных в других сервисах. Загрузка данных в сервис не должна требовать предварительно загрузки данных в другой платформенный сервис.
- Значение заголовка Content-Type должно определяться по расширению загружаемого файла данных и соответствовать типам из группы application.
    - Для файлов с расширением:
        - YML и YAML должен использоваться MIME тип: **application/x-yaml**
        - JSON - **application/json**
        - XML - **application/xml**
        - для остальных - application/octet-stream

## Подготовка дистрибутива

Файлы для импорта необходимо размещать в каталоге package/conf/data/_**<директория с файлами>**_, где директория с файлами - условное название загрузчика (например, routing)

Размещаемые в дистрибутиве файлы для загрузчика условно можно разделить на 3 вида:
- Файлы в подкаталоге templates - содержат файлы, которые **будут** импортированы в сервис, предварительно пройдя через **шаблонизацию** (типичные примеры - JSON, XML, YAML, CONF и т.д.).
- Файлы в подкаталоге parameters - файлы, содержащие стендозависимые параметры. Они **не будут** импортированы в сервис. Участвуют в **шаблонизации** файлов подкаталога _**templates**_. Мигрируют в репозиторий приложения по списку сценариев для запуска **MIGRATION_FP_CONF**, после чего можно **заменить** значения параметров на актуальные **для данного стенда**.
- Файлы в корне директории сервиса (package/conf/data/_**<директория с файлами>**_) - содержат файлы, которые **будут** импортированы в сервис, но для них отсутствует необходимость шаблонизации (ZIP, JPEG и т.д.).


Пример расположения файлов в дистрибутиве в директории package/conf/data/**routing**:
```text
package/
└── conf/
    └── data/
        └── audit/...
        └── bpm/...
        └── cfga/...
        └── dcgn_templates/...
        └── dictionary/...
        └── errors/...
        └── file_transfer/...
        └── hints/...
        └── logger/...
        └── op_history/...
        └── report/...
        └── ...
        └── routing/                      # Директория импорта в универсальный загрузчик
            ├── test.zip                    # Все файлы в корне директории импортируются "как есть", не шаблонизируются
            ├── templates/                  # Поддиректория с файлами для импорта, которые предварительно шаблонизируются
            │   ├── test_config1.json         # Первый импортируемый файл (предварительно шаблонизируется)
            │   └── test_config2.json         # Второй импортируемый файл (предварительно шаблонизируется)
            └── parameters/                 # Поддиректория со стендозависимыми параметрами
                ├── routing.conf              # Можно использовать всего один файл и хранить в нем все параметры
                ├── fallback.conf             # или разбить на несколько по какому-то логическому принципу
                └── priorities.conf           # В любом случае параметры во всех файлах будут объеденины в общий контекст
```

## Шаблонизация импортируемых файлов

Как ссылаться на параметры и источники параметров описано в [инструкции](../CDJE-config-files-handling/templatizing.md), раздел "Ссылка на параметры и источники параметров".

:::{important} 
Контекст для шаблонизации является общим, что означает, что в шаблонах подкаталога templates можно ссылаться на:
- репозиторий стенда - файлы /installer/system/efs/config/parameters/*
- репозиторий подсистемы - файлы /conf/config/parameters/*
- файлы параметров для cfga - файлы /conf/data/cfga/parameters/*
- файлы параметров для sup2 - файлы /conf/data/sup2/parameters/*
:::


## Настройка стенда

Для работы сценариев (playbooks) импортов необходимо, чтобы параметр `groovyToolName` в environment.json имел значение `groovy-4.0`.

Для добавления нового универсального загрузчика необходимо выполнить этапы (через обновление common-сегмента):
- Добавить в environment.json список сценариев для запуска нового сервиса в environment.json:

```json
"playbooks_import": {
/* ... */
  "IMPORT_<УСЛОВНОЕ НАЗВАНИЕ СЕРВИСА В ВЕРХНЕМ РЕГИСТРЕ>_PARAMS": {
    "id": 1234,     // Уникальный идентификатор в пределах секции playbooks_import
    "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>", // Необязательный параметр для отображения при выборе списка сценариев для запуска и в отчете в результатах
    "dataDir": "<директория с файлами сервиса>"                               // Обязательный параметр, указывающий на директорию в conf/data/ в дистрибутиве с данными для сервиса
  },
/* ... */
```

- Занести в `_global.resources.conf` адрес нового загрузчика в формате (через обновление common сегмента):
```
global.import.service.<условное название сервиса в нижнем регистре>.url=https://someuploaderhost.ca.<dns-name>/uploadercontext
```

Примеры списка сценариев для запуска и параметра адреса загрузчика (на примере ROUTING) в environment.json:

```json
"IMPORT_ROUTING_PARAMS": {
  "id": 14,
  "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>", // Необязательный параметр для отображения при выборе списка сценариев и в отчете в результатах
  "dataDir": "routing" // Обязательный параметр, указывающий на директорию в conf/data/ в дистрибутиве с данными для сервиса
},
```
_global.resources.conf
```
global.import.service.routing.url=https://someuploaderhost.ca.<dns-name>/uploadercontext
```

> Внимание! После добавления списка сценариев необходимо выполнить реконфигурацию job!

_**Опциональные настройки (настраивается на конкретном стенде):**_
environment.json
```json
"import": {  // опциональная секция в evironment.json для переопределения настроек заголовка Content-Type и параметров шаблонизации
  "contentTypes": { // устанавливает соответствие типов файлов и заголовка Content-Type при импорте
    "application/xml": [".xml"],
    "application/json": [".json"],
    "application/x-yaml": [".yml", ".yaml"]
  },
  "defaultContentType": "application/octet-stream", // если для типа файла не удалось найти соответствие в contentTypes, то будет использоваться это значение для заголовка Content-Type
  // ВНИМАНИЕ! Если указана настройка contentTypes, то этот параметр обязателен!
  "template": { // переопределение через environment.json настроек шаблонизации
    "componentParameters": [ // список паттернов поиска файлов конфигураций в РЕПОЗИТОРИИ приложений, которые будут участвовать в шаблонизации
      "conf/data/<componentCode>/parameters/*.conf",
      "conf/config/parameters/*.conf",
      "conf/inventory*/custom_property.yml",
      "conf/custom_property.conf.yml"
    ],
    "commonParameters": [    // список паттернов поиска файлов конфигураций в РЕПОЗИТОРИИ COMMON, которые будут участвовать в шаблонизации
      "installer/system/efs/config/parameters/_global.*.conf",
      "ansible/common.conf.yml",
      "ansible/kafka/*"
    ]
  }
},
```

### Настройка аутентификации загрузчика на стороне сервиса (или шлюза)

#### Настройка списка сценариев для запуска

При необходимости использования специфичного способа аутентификации для определенного сервиса импорта, необходимо указать параметры для соответствующего сценария в environment.json.
Дополнительно предусмотрен способ настройки аутентификации, позволяющий разместить все относящиеся к ней параметры в блоке сценария, а также реализовать шаблонизацию значений этих параметров.

В DOT реализован вариант работы с секретами через файл pipeline_vault.conf. Подробное описание представлено в инструкции [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md). Функциональность работает как со старым, так и с новым вариантом заполнения настроек аутентификации. Значение секрета должно соответствовать имени параметра в файле pipeline_vault.conf (примеры приведены ниже).

**Старый вариант**: в блоке сценария указывается только тип аутентификации (`ott`, `iam`, `openid`) в параметре `authType` в environment.json:

```json
/* ... */
      "IMPORT_<УСЛОВНОЕ НАЗВАНИЕ СЕРВИСА В ВЕРХНЕМ РЕГИСТРЕ>_PARAMS": {
        "id": 16,
        "authType": "ott"
      },
/* ... */
```

**Новый вариант**: блок `authParams`, где ключ — наименование типа аутентификации (`ott`, `iam`, `openid`), а значение — строка с указанием значения credential (для простых типов, например, `basic`).

:::{warning}
Если у типа, кроме самого credential, отсутствуют другие настройки или все настройки централизованные, можно использовать сокращенную запись в environment.json (в примере ниже `auth_type2`):

```json
/* ... */
      "IMPORT_<УСЛОВНОЕ НАЗВАНИЕ СЕРВИСА В ВЕРХНЕМ РЕГИСТРЕ>_PARAMS": {
        "id": 16,
        "authParams": {
            "auth_type1": {
                "<example_param_name>": "<example_param_creds>",
                /* ... */
            },
            "auth_type2": "<example_param_creds>",    // Сокращенная запись
            /* ... */
        }
      },
/* ... */
```
:::

:::{warning}
Для параметров типов аутентификации также реализовано частичное перекрытие, т.е. часть или все параметры можно размещать как в блоке сценария, так и в блоке среды (для самих credential - в блоке credentials среды).
:::

Например, для **ОТТ** (описание смотрите ниже) можно указать в **environment.json** настройки следующим образом:
```json
    /* ... */
    "playbooks_import": {
      /* ... */
      "IMPORT_ROUTING_PARAMS": {
        "id": 14,
        "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>",
        "dataDir": "routing",
        "authParams": {
            "ott": {
                /* ... */
                // Сертификат. приватный ключ (в случае PEM) и ID модуля для сервиса указываем свой
                "ottStoreSec": "ottStoresSec",
                "ottClientCer": "ottClientCer",
                "ottModuleID": "ott-devops-test",

            }
        }
      },
      /* ... */
    },
    "credentials": {
      /* ... */
      // Хранилище CA общее для всех, указываем в credentials среды 
      "ottClientKeystore": "ottClientKeystore",
      /* ... */
    },
    /* ... */
    // Остальные общие настройки указываем в настройках среды
    "ottClientRealm": "mmt",
    "ottClientDefaultRealm": "mmt",
    "ottApplicationAttributeID": "<...>",
    "ottClientMmtActionAttrID": "<...>",
    "ottClientMmtResourceAttrID": "<...>",
    "ottServiceAlias": "ott-service",
    "ottClientStoreType": "PKCS12",
    "ottClientHosts": "< IP_ADDRESS_1 >,< IP_ADDRESS_2 >",
    "ottClientUrlTemplate": "http://stub:<port>/ott-service/rest/token",
    "ottClientTlsVersion": "TLSv1.2",
    /* ... */
}
```

:::{warning}
Также в новом варианте в секции `playbooks_import` доступна **шаблонизация**, которая позволяет ссылаться в параметрах сценариев на значения из **subsystem.json**. Таким образом достигается возможность использовать credentials **индивидуально** для каждого приложения.
:::

Например, если указать в **environment.json** настройках сценария такой шаблон:
```json
/* ... */
    "IMPORT_BPM_PARAMS": {
        "id": 17,
        "authParams": {
            "openid": {
                "useOfflineOpenIdToken": "true",
                "openidOfflineToken": "{% if fpConfig.openIdOfflineToken is defined %}hashicorp:${opsHashiCorpCred}:${opsPathCommon}:{{fpConfig.openIdOfflineToken}}{% else %}{{ credentials.openidOfflineToken }}{% endif %}"
            }
        }
    },
/* ... */
```
А в настройках в **subsystem.json** указан параметр `openIdOfflineToken`:
```json
/* ... */
    "DEVOPS_TEST_FP_SEGMENT": {
        "nexus_repo": "Nexus_repo_name",
        "groupId": "...",
        "sectorId": "CORE",
        "fpType": "bts",
        "fpi_name": "devops_test_fp",
        "fpi_name_ose": "test-fp",
        "artifactId": "...",
        "versionFilter": "D-01",
        "openIdOfflineToken": "openidOfflineTokenTEST",
        "at": {
            "artifactId": "..."
        }
    },
/* ... */
```    
То будет получен следующий результат шаблонизации в **environment.json**:
```json
/* ... */
    "IMPORT_BPM_PARAMS": {
        "id": 17,
        "authParams": {
            "openid": {
                "useOfflineOpenIdToken": "true",
                "openidOfflineToken": "hashicorp:CredAppRoleTest:/DEV/.../FH/KV/:openidOfflineTokenTEST"
            }
        }
    },
/* ... */
```
Как видно из примера, теперь можно настраивать параметры аутентификации импортов индивидуально для каждого приложения.

#### BASIC

##### Старый вариант

Дефолтный вариант. Используется для тенантной изоляции и привязан к значению `TENANT_CODE`.

Если настроен корректно, то к HTTP запросу добавляется заголовок `Authorization: Basic <base64value>`.

В common.conf.yml указывается параметр TENANT_CODE. Его значение - это логин. 
В _passwords.conf указан параметр `import.tenant.<TENANT_CODE>.password`. Его значение - это пароль. Если параметр отсутствует, то соответствующий заголовок (`Authorization: Basic <base64value>`) не формируется.

Пример заполнения **common.conf.yml**:

```yaml
# ...
TENANT_CODE=CORE
# ...
```
Пример заполнения **\enviroment_vault.conf (расшифрованный)**
(см. [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md)):

```properties
# ...
import.tenant.CORE.password=123456
# ...
```

##### Новый вариант

Требуется указать в блоке `basic` в `authParams` параметр `basicCreds` с именем credential в environment.json:
```json
/* ... */
      "IMPORT_<УСЛОВНОЕ НАЗВАНИЕ СЕРВИСА В ВЕРХНЕМ РЕГИСТРЕ>_PARAMS": {
        "id": 16,
        "authParams": {
            "basic": {
                "basicCreds": "<credName>" // credential с логином и паролем для basic аутентификации
            }
        }
      },
/* ... */
```

Пример заполнения environment.json:
```json
/* ... */
      "IMPORT_SOME_SERVICE_PARAMS": {
        "id": 16,
        "authParams": {
            "basic": {
                "basicCreds": "hashicorp:${opsHashiCorpCred}:${opsPathCommon}:basicCreds" // credential с логином и паролем для basic аутентификации
            }
        }
      },
/* ... */
```

Допускается использовать сокращенный вариант заполнения environment.json:

```json
/* ... */
      "IMPORT_SOME_SERVICE_PARAMS": {
        "id": 16,
        "authParams": {
            "basic": "hashicorp:${opsHashiCorpCred}:${opsPathCommon}:basicCreds" // credential с логином и паролем для basic аутентификации
        }
      },
/* ... */
```

#### MTLS

##### Старый вариант

Включается всегда, когда взаимодействие с сервисом импорта происходит по протоколу HTTPS.

> Замечание: В зависимости от конфигурации для получения доступа к сервису, на шлюзе может потребоваться добавление соответствующего CN.

Описание процесса получения сертификатов и создания credentials можно найти в инструкции [TLS: Настройка credentials в Jenkins](../CDJE-jenkins-credentials-management/TSL-jenkins-credentials-setup.md).

##### Новый вариант

Credentials указываются в сценарии в environment.json:
```json
/* ... */
      "IMPORT_<УСЛОВНОЕ НАЗВАНИЕ СЕРВИСА В ВЕРХНЕМ РЕГИСТРЕ>_PARAMS": {
          "id": 16,
          "authParams": {
              "mtls": {
                  "gatewayClientCer": "hashicorp:${opsHashiCorpCred}:${opsPathCommon}:gateway_client_cer",
                  "gatewayClientKey": "hashicorp:${opsHashiCorpCred}:${opsPathCommon}:gateway_client_key",
                  "gatewayClientKeystore": "hashicorp:${opsHashiCorpCred}:${opsPathCommon}:gateway_client_keystore"
              }
          }
      },
/* ... */
```

Пример для PKI-движка (подробнее в инструкции [Поддержка типизированных engines в HashiCorp для секретов CDJE и приложений](../CDJE-hashicorp-integration/pipeline-engines.md))
В **pipeline_vault.conf**:
```
{% set opsCredID = lookup('custom_vars', 'global.hashicorp.opsHashiCorpCred') %}
{% set namespace_id = lookup('custom_vars','global.hashicorp.opsHashiCorpNamespace') %}

{% set mtls_cn = lookup("custom_vars", "global.platform.mtls.cert.client.cn") %}

{% set mtls_client_request_parameters = {
  'common_name': mtls_cn,
  'format': 'pem',
  'private_key_format': 'pem'
  }
%}

{% set mtls_path_pki = lookup("custom_vars", "global.hashicorp.mtlsPathPKI") %}
{% set mtls_path_trust = lookup("custom_vars", "global.hashicorp.mtlsPathTrust") %}

{% set mtls_client_request = lookup('community.hashi_vault.hashi_vault.vault_write', mtls_path_pki, namespace=namespace_id, token=lookup('custom_vars', opsCredID), data=mtls_client_request_parameters).data %}
{% set mtls_truststore_request = lookup('community.hashi_vault.hashi_vault', 'secret='+ mtls_path_trust, namespace=namespace_id, token=lookup('custom_vars', opsCredID)) %}

mtls_cer={"secretFileBase64": "{{ mtls_client_request['certificate'] | b64encode }}" }
mtls_key={"secretFileBase64": "{{ mtls_client_request['private_key'] | b64encode }}" }
mtls_keystore={"secretFileBase64": "{{ mtls_truststore_request['mtls-ca.crt.pem'] | b64decode | b64encode }}" }
```

В **environment.json** в настройках плейбука указываем ключи соотвествующих параметров из **pipeline_vault.conf**:
```json
 "playbooks_import": {
      /* ... */
      "IMPORT_ROUTING_PARAMS": {
        "id": 14,
        "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>",
        "dataDir": "routing",
        "authParams": {
              "mtls": {
                  "gatewayClientCer": "mtls_cer",
                  "gatewayClientKey": "mtls_key",
                  "gatewayClientKeystore": "mtls_keystore"
              }
        }
      },
```

#### OTT

Условие: дистрибутив мигратора должен содержать cli-утилиту ott-client.jar.

##### Старый вариант

Настройки в environment.json:
```json
      "installer": {
      /* ... */
          "migration": { // Блок скачивания дистрибутива мигратора (содержащего утилиту ott-client.jar)
              "groupId": "<groupId>", // GAV мигратора
              "artifactId": "<aritfactID>",
              "version": "<version>",
              "classifier": "<classifier>",
              "packaging": "<packaging>"
          },
        /* ... */
      },
      /* ... */
      "playbooks_import": {
          /* ... */
          "IMPORT_<УСЛОВНОЕ НАЗВАНИЕ СЕРВИСА В ВЕРХНЕМ РЕГИСТРЕ>_PARAMS": {
              "id": 1234,     // Уникальный идентификатор в пределах секции playbooks_import
              "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>", // Необязательный параметр для отображения при выборе списка сценариев для запуска и в отчете в результатах
              "dataDir": "<директория с файлами сервиса>" // Обязательный параметр, указывающий на директорию в conf/data/ в дистрибутиве с данными для сервиса              
              "authType": "ott"
          },
      /* ... */
      },
      "credentials": {
          /* ... */
          "ottClientCer": "<ottClientCer>", // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащим хранилище с приватным ключем модуля, который вызывает API
          "ottClientKeystore": "<ottClientKeystore>", // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащим хранилище с публичным ключем сервера ОТТ и доверенными сертификатами для  Tls
          "ottStoreSec": "<ottStoresSec>" // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащим с пароль от хранилищ приватного ключа и трастов
      },
      /* ... */
      // обязательные параметры подключения в OTT
      "ottClientHosts": "<host1>:<port1>,<host2>:<port2>", // Список через ','  host:port  узлов сервера ОТТ
      "ottModuleID": "<ott-module-id>", //  ID модуля, который вызывает API (рекомендуемое значение - devops-tools-pipeline)
      // опциональные
      "ottClientUrlTemplate": "<urlTemplate>" // Шаблон ссылки к серверу ОТТ
      "ottClientTlsVersion": "<tlsVersion>" // Версия TLS
      "ottClientRealm": "<clientRealm>" // Область авторизации для инициализации клиента
      "ottClientDefaultRealm": "<clientDefaultrRealm>" // Область авторизации для запросов токена
      "ottApplicationAttributeID": "<attributeId>" // Идентификатор атрибута авторизации приложения
      "ottClientMmtActionAttrID": "<actionAttrId>" // Идентификатор атрибута авторизации действия
      "ottClientMmtResourceAttrID": "<resourceAttrId" // Идентификатор атрибута авторизации имени API
      "ottServiceAlias": "<ottServiceAlias>" // Алиас публичного ключа ОТТ
      "ottClientStoreType": "<storeType>"  // Тип хранилища ключей и хранилища трастов
      /* ... */
}
```

Пример заполнения параметров environment.json:
```json
      "installer": {
          /* ... */
          "migration": {
              "groupId": "Nexus_PROD",
              "artifactId": "CI01027846_AS_EFS_Installer.Migration",
              "version": "D-01.001.00-326",
              "classifier": "distrib",
              "packaging": "zip"
          },
          /* ... */
      },
      /* ... */
      "playbooks_import": {
      /* ... */
          "IMPORT_ROUTING_PARAMS": {
              "id": 14,
              "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>",
              "dataDir": "routing",
              "authType": "ott"
          },
      /* ... */
      },
      "credentials": {
          /* ... */
          "ottClientCer": "ottClientCer",
          "ottClientKeystore": "ottClientKeystore",
          "ottStoreSec": "ottStoresSec"
      },
      /* ... */
      "ottClientHosts": "< IP_ADDRESS_1 >,< IP_ADDRESS_2 >",
      "ottModuleID": "ott-devops-test",
      "ottClientUrlTemplate": "http://stub:8443/ott-service/rest/token",
      "ottClientTlsVersion": "TLSv1.2",
      "ottClientRealm": "mmt",
      "ottClientDefaultRealm": "mmt",
      "ottApplicationAttributeID": "<...>",
      "ottClientMmtActionAttrID": "<...>",
      "ottClientMmtResourceAttrID": "<...>",
      "ottServiceAlias": "ott-service",
      "ottClientStoreType": "PKCS12",
      /* ... */
}
```

##### Новый вариант

Настройки в environment.json:
```json
    "installer": {
      /* ... */
      "migration": { // Блок скачивания дистрибутива мигратора (содержащего утилиту ott-client.jar)
        "groupId": "<groupId>", // GAV мигратора
        "artifactId": "<aritfactID>",
        "version": "<version>",
        "classifier": "<classifier>",
        "packaging": "<packaging>"
      },
      /* ... */
    },
    /* ... */
    "playbooks_import": {
      /* ... */
      "IMPORT_<УСЛОВНОЕ НАЗВАНИЕ СЕРВИСА В ВЕРХНЕМ РЕГИСТРЕ>_PARAMS": {
        "id": 1234,     // Уникальный идентификатор в пределах секции playbooks_import
         "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>", // Необязательный параметр для отображения при выборе сценария и в отчете в результатах
         "dataDir": "<директория с файлами сервиса>" // Обязательный параметр, указывающий на директорию в conf/data/ в дистрибутиве с данными для сервиса              
        "authParams": {
            "ott": {
                "ottStoreSec": "<ottStoresSec>", // ID credential Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащим с пароль от хранилищ приватного ключа и трастов
                "ottClientCer": "<ottClientCer>", // ID credential Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащим хранилище с приватным ключем модуля, который вызывает API
                // обязательные параметры подключения в OTT
                "ottClientHosts": "<host1>:<port1>,<host2>:<port2>", // Список через ','  host:port  узлов сервера ОТТ
                "ottModuleID": "<ott-module-id>", // ИД модуля, который вызывает API (рекомендуемое значение - devops-tools-pipeline)
                // опциональные
                "ottClientUrlTemplate": "<urlTemplate>" // Шаблон ссылки к серверу ОТТ
                "ottClientTlsVersion": "<tlsVersion>" // Версия TLS
            }
        }
      },
      /* ... */
    },
    "credentials": {
      /* ... */
      // пример частичного перекрытия: один credential остался в этой секции, 2 других - в секции сценария
      "ottClientKeystore": "<ottClientKeystore>", // ID credential Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащим хранилище с публичным ключем сервера ОТТ и доверенными сертификатами для  Tls
      /* ... */
    } 
    /* ... */
    // пример #2 частичного перекрытия: обязательные параметры и 2 опциональных перенесены в секцию сценария, остальные остались в этой секции
    // опциональные
    "ottClientRealm": "<clientRealm>" // Область авторизации для инициализации клиента
    "ottClientDefaultRealm": "<clientDefaultrRealm>" // Область авторизации для запросов токена
    "ottApplicationAttributeID": "<attributeId>" // Идентификатор атрибута авторизации приложения
    "ottClientMmtActionAttrID": "<actionAttrId>" // Идентификатор атрибута авторизации действия
    "ottClientMmtResourceAttrID": "<resourceAttrId" // Идентификатор атрибута авторизации имени API
    "ottServiceAlias": "<ottServiceAlias>" // Алиас публичного ключа ОТТ
    "ottClientStoreType": "<storeType>"  // Тип хранилища ключей и хранилища трастов
    /* ... */
}
```

Пример заполнения параметров environment.json:
```json
    "installer": {
      /* ... */
      "migration": {
        "groupId": "Nexus_PROD",
        "artifactId": "CI01027846_AS_EFS_Installer.Migration",
        "version": "D-01.001.00-326",
        "classifier": "distrib",
        "packaging": "zip"
      },
      /* ... */
    },
    /* ... */
    "playbooks_import": {
      /* ... */
      "IMPORT_ROUTING_PARAMS": {
        "id": 14,
        "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>",
        "dataDir": "routing",
        "authParams": {
            "ott": {
                "ottStoreSec": "ottStoresSec",
                "ottClientCer": "ottClientCer",
                "ottClientHosts": "< IP_ADDRESS_1 >,< IP_ADDRESS_2 >",
                "ottModuleID": "ott-devops-test",
                "ottClientUrlTemplate": "http://stub:8443/ott-service/rest/token",
                "ottClientTlsVersion": "TLSv1.2",
            }
        }
      },
      /* ... */
    },
    "credentials": {
      /* ... */
      "ottClientKeystore": "ottClientKeystore",
      /* ... */
    },
    /* ... */
    "ottClientRealm": "mmt",
    "ottClientDefaultRealm": "mmt",
    "ottApplicationAttributeID": "<...>",
    "ottClientMmtActionAttrID": "<...>",
    "ottClientMmtResourceAttrID": "<...>",
    "ottServiceAlias": "ott-service",
    "ottClientStoreType": "PKCS12",
    /* ... */
}
```

##### Настройки credential для авторизации OTT

Для работы авторизации ОТТ необходимо выпустить сертификаты и создать для них соответствующие credentials в Jenkins или HashiCorp Vault.

Процедура создания сертификатов может отличаться в зависимости от среды, экземпляра платформы и протоколов ее сопровождения.

После создания сертификата необходимо создать credentials в Jenkins или HashiCorp Vault:
- Для хранилища с приватным ключом модуля (настройка ottClientCer) - тип Secret File;
- Для хранилища с публичным ключом сервера ОТТ и доверенными сертификатами для TLS (настройка ottClientKeystore) - тип Secret File;
- Для паролей от хранилищ приватного ключа и трастов (настройка ottStoreSec) - тип Secret Text.

:::{warning}
В DOT реализована возможность использовать для аутентификации ОТТ-сертификаты в формате PEM. 
В этом случае назначение параметров меняется следующим образом:
- `ottClientCer` - сертификат модуля в формате PEM - тип Secret File;
- `ottClientKeystore` - хранилища с публичным ключом сервера ОТТ и доверенными сертификатами для TLS в формате PEM - тип Secret File;
- `ottStoreSec` - приватный ключ модуля в формате PEM - **тип Secret File**;
- Параметр `ottClientStoreType` должен иметь значение PEM.
:::

Пример для PKI-движка для сертификатов в формате PEM (подробнее в инструкции [Поддержка типизированных engines в HashiCorp для секретов CDJE и приложений](../CDJE-hashicorp-integration/pipeline-engines.md)):
- В **pipeline_vault.conf**:
   ```
   {% set opsCredID = lookup('custom_vars', 'global.hashicorp.opsHashiCorpCred') %}
   {% set namespace_id = lookup('custom_vars','global.hashicorp.opsHashiCorpNamespace') %}
   
   {% set ott_cn = lookup("custom_vars", "global.platform.ott.cert.client.cn") %}
   
   {% set ott_client_request_parameters = {
     'common_name': ott_cn,
     'format': 'pem',
     'private_key_format': 'pem'
     }
   %}
   
   {% set ott_path_pki = lookup("custom_vars", "global.hashicorp.ottPathPKI") %}
   {% set ott_path_trust = lookup("custom_vars", "global.hashicorp.ottPathTrust") %}
   
   {% set ott_client_request = lookup('community.hashi_vault.hashi_vault.vault_write', ott_path_pki, namespace=namespace_id, token=lookup('custom_vars', opsCredID), data=ott_client_request_parameters).data %}
   {% set ott_truststore_request = lookup('community.hashi_vault.hashi_vault', 'secret='+ ott_path_trust, namespace=namespace_id, token=lookup('custom_vars', opsCredID)) %}
   
   ott_cer={"secretFileBase64": "{{ ott_client_request['certificate'] | b64encode }}" }
   ott_key={"secretFileBase64": "{{ ott_client_request['private_key'] | b64encode }}" }
   ott_keystore={"secretFileBase64": "{{ ott_truststore_request['ott-ca.crt.pem'] | b64decode | b64encode }}" }
   ```
- В **environment.json** в настройках плейбука указываются ключи соотвествующих параметров из **pipeline_vault.conf**:
   ```json
    "playbooks_import": {
         /* ... */
         "IMPORT_ROUTING_PARAMS": {
           "id": 14,
           "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>",
           "dataDir": "routing",
           "authParams": {
               "ott": {
                   /* ... */
                   // ott_cer и ott_key из pipeline_vault.conf
                   "ottStoreSec": "ott_key",
                   "ottClientCer": "ott_cer",
                   "ottModuleID": "ott-devops-test"
   
               }
           }
         },
         /* ... */
       },
       "credentials": {
         /* ... */
         // ott_keystore из pipeline_vault.conf
         "ottClientKeystore": "ott_keystore",
         "ottClientStoreType": "PEM"
         /* ... */
       },
   ```

#### JWT (openID)

Способ аутентификации, основанный на токенах.
Токен может быть офлайн и храниться в credentials для использования напрямую или может быть получен от сервера IAM по clientID и clientSecret.

Для использования офлайн-токена, необходимо выставить параметр useOfflineOpenIdToken в "true".

##### Старый вариант

Настройки в environment.json:
```json
      /* ... */
      "useOfflineOpenIdToken": "true|false" // true - используется offline-токен, false или отсутствует настройка - online
      "credentials": {
          // при использовании offline токена
          "openidOfflineToken": "<offlienTokenID>" // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащего offline-токен доступа к сервису
          // при получении токена напрямую из IAM
          "openidCreds": "<userPassswordCredentialsId>" // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащего clientId и secret (как логин и пароль) для получения online-токена IAM
          //для HashiCorp Vault:
          // при использовании offline токена
          "openidOfflineToken": "hashicorp:<jenkinsCredWithToken>:<path>:openidOfflineToken" // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащего offline-токен доступа к сервису
          // при получении токена напрямую из IAM
          "openidCreds": "hashicorp:<jenkinsCredWithToken>:<path>:openidClient" // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащего clientId и secret (логин и пароль) для получения online-токена IAM   
      }
      /* ... */
      // Дополнительные настройки для онлайн получения токена
      "keycloakHost": "<host>", // Хост keycloak
      "keycloakPort": "<port>", // Порт keycloak
      "keycloakRealm": "<realmId>", // Realm
      /* ... */
}
/* ... */
```

Пример заполнения environment.json для Jenkins credentials:
```json
/* ... */
      "useOfflineOpenIdToken": "true",
      "credentials": {
          "openidOfflineToken": "secretTextCredentialsId"
          "openidCreds": "userPassswordCredentialsId"
      }
      /* ... */
      // Дополнительные настройки для онлайн получения токена
      "keycloakHost": "127.0.0.1",
      "keycloakPort": "8080",
      "keycloakRealm": "realmId",
      /* ... */
}
/* ... */
```

Пример заполнения environment.json для HashiCorp Vault credentials:
```json
/* ... */
      "useOfflineOpenIdToken": "true",
      "credentials": {
          "openidOfflineToken": "hashicorp:${opsHashiCorpCred}:${opsPathCommon}:openidOfflineToken"
          "openidCreds": "hashicorp:${opsHashiCorpCred}:${opsPathCommon}:openidCreds"
      }
      /* ... */
      // Дополнительные настройки для онлайн получения токена
      "keycloakHost": "127.0.0.1",
      "keycloakPort": "8080",
      "keycloakRealm": "realmId",
      /* ... */
      }
      /* ... */
```

##### Новый вариант

Настройки в environment.json:
```json
/* ... */
    /* ... */
    "playbooks_import": {
      /* ... */
      "IMPORT_<УСЛОВНОЕ НАЗВАНИЕ СЕРВИСА В ВЕРХНЕМ РЕГИСТРЕ>_PARAMS": {
        "id": 1234,     // Уникальный идентификатор в пределах секции playbooks_import
         "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>", // Необязательный параметр для отображения при выборе сценариев и в отчете в результатах
         "dataDir": "<директория с файлами сервиса>" // Обязательный параметр, указывающий на директорию в conf/data/ в дистрибутиве с данными для сервиса              
        "authParams": {
            "openid": {
                // Тип используемого токена теперь можно задать отдельно для каждого сценария. Если отсутствует в этой секции, берется из общих настроек среды
                "useOfflineOpenIdToken": "true|false" // true - используется offline-токен, false или отсутствует настройка - online
                // при использовании offline токена
                "openidOfflineToken": "<offlienTokenID>" // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащего offline-токен доступа к сервису
                // при получении токена напрямую из IAM
                "openidCreds": "<userPassswordCredentialsId>" // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащего clientId и secret (как логин и пароль) для получения online-токена IAM
                "keycloakRealm": "<realmId>", // Realm
            }
        }
      },
      /* ... */
    },
    /* ... */
    "credentials": {  
        /* ... */
        //Часть credentials можно оставить как в старом варианте. Приведен пример для HashiCorp Vault:
        // при использовании offline токена
        "openidOfflineToken": "hashicorp:<jenkinsCredWithToken>:<path>:openidOfflineToken" // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащего offline-токен доступа к сервису
        // при получении токена напрямую из IAM
        "openidCreds": "hashicorp:<jenkinsCredWithToken>:<path>:openidClient" // ID credentials Jenkins, имя параметра в pipeline_vault.conf или HashiCorp Vault, содержащего clientId и secret (логин и пароль) для получения online-токена IAM   
        /* ... */
    }
    /* ... */
    // Дополнительные настройки для онлайн получения токена. Realm для примера был перенесен в секцию сценария
    "keycloakHost": "<host>", // Хост keycloak
    "keycloakPort": "<port>", // Порт keycloak
    /* ... */
 
}
/* ... */
```

Пример заполнения environment.json для Jenkins credentials:
```json
/* ... */
    "playbooks_import": {
      /* ... */
      "IMPORT_ROUTING_PARAMS": {
        "id": 14,
        "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>я",
        "dataDir": "routing",
        "authParams": {
            "openid": {
                "useOfflineOpenIdToken": "true",
                "openidOfflineToken": "secretTextCredentialsId"
                // Realm для онлайн получения токена
                "keycloakRealm": "realmId",
            }
        }
      },
    /* ... */
    }
    /* ... */
    "credentials": {
        /* ... */
        "openidCreds": "userPassswordCredentialsId"
        /* ... */
    }
    /* ... */
    // Дополнительные настройки для онлайн получения токена
    "keycloakHost": "127.0.0.1",
    "keycloakPort": "8080",
    /* ... */
}
/* ... */
```

Пример заполнения environment.json для HashiCorp Vault credentials:
```json
/* ... */
    "playbooks_import": {
      /* ... */
      "IMPORT_ROUTING_PARAMS": {
        "id": 14,
        "description": "Импорт параметров приложения <КРАТКОЕ ОПИСАНИЕ СЕРВИСА>",
        "dataDir": "routing",
        "authParams": {
            "openid": {
                "useOfflineOpenIdToken": "true",
                "openidOfflineToken": "hashicorp:${opsHashiCorpCred}:${opsPathCommon}:openidOfflineToken"
                // Realm для онлайн получения токена
                "keycloakRealm": "realmId",
            }
        }
      },
    /* ... */
    }
    /* ... */
    "credentials": {
        /* ... */
        "openidCreds": "hashicorp:${opsHashiCorpCred}:${opsPathCommon}:openidCreds"
        /* ... */
    }
    /* ... */
    // Дополнительные настройки для онлайн получения токена
    "keycloakHost": "127.0.0.1",
    "keycloakPort": "8080",
    /* ... */
}
/* ... */
```

### Настройка списка заголовков

:::{warning}
Функциональность доступна начиная с версии 1.7
:::

Добавлена возможность настройки в environment.json списка HTTP-заголовков как для всех загрузчиков в целом, так и для каждого загрузчика отдельно.

Глобальный список HTTP-заголовков настраивается в секции playbooks_import в опциональном разделе **parameters**, в котором в подразделе **headers** настраиваются общие для всех загрузчиков HTTP-заголовки:

Настройки в environment.json
```json
/* ... */
"playbooks_import": {
  "parameters": {
    "headers": {
      "exampleHeader1": "value1",
      "exampleHeader2": "value2",
      /* ... */
      "exampleHeaderX": "valueX"
    }
  },
  /* ... */
},
/* ... */
```

В настройках сценариев (playbooks) загрузчиков также реализована поддержка раздела **headers** со списком заголовков.

Настройки в environment.json
```json
/* ... */
"playbooks_import": {
  "IMPORT_<SERVICE_NAME>_PARAMS": {
    "id": 16,
    /* ... */            
    "headers": {
      "exampleHeader1": "value1",
      "exampleHeader2": "value2",
      /* ... */
      "exampleHeaderX": "valueX"
    },
    /* ... */
  },
}
/* ... */
```

Приоритет HTTP-заголовков реализован следующим образом:
  - заголовки общие для всех сценариев (playbooks) из секции playbooks_import.parameters.headers;
  - заголовки заданные для конкретного сценария в его настройках в секции headers - переопределяют общие заголовки.

Список заголовков объединяется, отсутствующие ключи должны добавляться в список, значения для **совпадающих ключей** должны формироваться **согласно описанным выше приоритетам**. 

Если в конечном списке заголовков, полученном после объединения, какие-либо заголовки имеют значение **"null"**, такие заголовки **не должны** передаваться при вызове платформенных сервисов.

Если для какого-то загрузчика нужно отключить передачу заголовка, который настроен в качестве общего для всех остальных загрузчиков, он переопределяется со значением "null" в настройках этого загрузчика.

Пример в environment.json
```json
/* ... */
  "playbooks_import": {
    "parameters": {
      "headers": {
        "exampleHeader1": "value1",
        "exampleHeader2": "value2",
        /* ... */
        "exampleHeaderX": "valueX"
      }
    },
    /* ... */
    "IMPORT_<SERVICE_NAME>_PARAMS": {
      "id": 16,
      /* ... */
      "headers": {
        "exampleHeader1": "null",
        "exampleHeader2": "null",
        /* ... */
      },
      /* ... */
    }
  }
/* ... */
```
По расширению файла определяется заголовок Content-Type, описанное выше поведение также касается и этого заголовка, реализована возможность его переопределения.

### Настройка HTTP-метода

:::{warning}
Функциональность доступна начиная с версии Platform V DevOps Tools (DOT) 1.7.
:::

Появилась возможность переопределить HTTP-метод, используемый для импорта.

По-умолчанию сохраняется текущее поведение, используется HTTP-метод POST.

Для отдельных сервисов реализована возможность переопределения используемого по умолчанию HTTP-метода в параметре httpMethod.

Т.к. подразумевается, что вызываемый сервис должен принимать данные в теле запроса, список возможных значений для параметра httpMethod должен быть ограничен справочником: POST, PUT, DELETE и PATCH.

environment.json
```json
{
  "playbooks_import": {
    /* ... */
    "IMPORT_<SERVICE_NAME>_PARAMS": {
      "id": 22,
      /* ... */
      "httpMethod": "PUT",
      /* ... */
    }
  }
}
```
В случае, если администраторы указали в качестве значения пустую строку или значение не из справочника, задание завершится с ошибкой.

### Настройка списка адресов
:::{warning}
Функциональность доступна начиная с версии Platform V DevOps Tools (DOT) 1.7.
:::
В настройках отдельного сервиса появилась возможность настроить адрес в параметре `urls` в настройке сценария.

Пример в environment.json
```json
{
  "playbooks_import": {
    /* ... */
    "IMPORT_<SERVICE_NAME_1>_PARAMS": {
      "id": 33,
      /* ... */
      "urls": "https://service-host:port/some-service-import/rest/v2/import/dicts/file"
      /* ... */
    },
    "IMPORT_<SERVICE_NAME_2>_PARAMS": {
      "id": 34,
      /* ... */
      "urls": [
        "http://host1/health/status/bpm/truebody",
        "https://host2/health/status/bpm/truebody"
      ]
      /* ... */
    }
  }
}
```

#### Алгоритм работы
- Если в параметре `urls` указана строка, вместо адреса из _global.resources.conf должно использоваться указанное значение.
- Если в параметре `urls` указан массив строк, сохраняется поведение, если в _global.resources.conf указан список адресов через запятую, но используется массив из параметра `urls`.
- Если параметр `urls` не задан, используется значение из _global.resources.conf.
- В значении параметра `urls` должна поддерживаться шаблонизация, чтобы в адресе можно было ссылаться на параметры, доступные в контексте шаблонизации.

### Поддержка шаблонизации в **HTTP-заголовках** и параметре **urls**

Для списков HTTP-заголовков реализована возможность использования в качестве значений ссылок на переменные в формате `{{ xxx }}` или `{{ lookup('custom_vars', 'xxx') }}`, доступные в контексте шаблонизации environment.json. 

Реализована возможность использования в качестве значения HTTP-заголовка имени отправляемого файла и/или его расширения.

Это достигается использованием новых уникальных плейсхолдеров с переменными `%{fileName}%`, `%{fileExtension}%` и `%{fileNameWithExtension}%`.

Данные переменные должны раскрываться непосредственно в процессе отправки файла в платформенный сервис.

Переменные также поддерживаются в параметре `urls`.

Пример в environment.json
```json
/* ... */
  "playbooks_imports": {
    "parameters": {
      "headers": {
        /* ... */
        "parameters-from-file": "%{fileName}%.%{fileNameExtension}%",
        /* ... */
        "updated-by-user": "{{ env.BUILD_USER_ID }}",
        /* ... */
      },
    },
    "IMPORT_<SERVICE_NAME>_PARAMS": {
      "id": 16,
      /* ... */
      "urls": "https://service-host:port/some-service-import/%{fileName}/some/path"
      /* ... */
      "headers": {
        /* ... */
        "parameters-from-file": "%{fileName}%.%{fileNameExtension}%",
        /* ... */
        "updated-by-user": "{{ env.BUILD_USER_ID }}",
        /* ... */
      },
      /* ... */
    },
  }
/* ... */
```

## Запуск универсального загрузчика из командной строки
Для универсального загрузчика существует возможность запуска из командной стройки. Для этого используется модуль импортов, поставляемый в составе продукта DOT.

### Требования
- установленный sdk groovy версии, указанной в [системных требованиях](../about/system-requirements.md);
- локально клонированный репозиторий DOT;
- в директории с локально клонированным репозиторием DOT должны быть права на чтение и запись в корне и во всех поддиректориях.


### Команда запуска
Модуль импорта находится в репозитории DOT по пути modules/importer:
```
sh <полный путь до директории модуля импорта>/bin/importer -i|--importer <importername> -a|--auth <authtypes> -u|--url <urls> [-d|--data-path <basedatapath> | -f|--files <files>] -s|--source <os|mingw64|jenkins> -p|--parameter <key=value> -ch|--custom-header <header-name=header-value> -q|--query-parameter <parameter-name=parameter-value>
```

### Описание параметров
#### `-a,--auth <arg>`
Используемые типы аутентификации через запятую.
Поддерживаемые типы: `basic`, `mtls`, `ott`, `openid`.
Параметры для каждого из типов задаются через параметр `-p` (см. описание ниже) или через переменные окружения (см. пример ниже).


#### `-ch,--custom-header <arg>`
Дополнительные заголовки HTTP-запроса задаются в формате `ключ=значение` через запятую или каждый отдельно (см. пример ниже).


#### `-d,--data-path <arg>`
Путь к распакованному дистрибутиву (путь до директории conf), собранному по стандартам Platform V.
Является взаимоисключающим с параметром `-f`. Имеет приоритет ниже.


#### `-f,--files <arg>`
Произвольный путь или ant-паттерн до импортируемых файлов. 
Является взаимоисключающим с параметром `-d`. Имеет приоритет выше.


#### `-i,--importer <arg>`
Условное имя загрузчика. При отсутствии параметра `importerDataDir`, по имени определяется папка в дистрибутиве, из которой будут импортироваться файлы. 


#### `-p,--parameter <arg>`
Дополнительные параметры `ключ=значение` задаются через запятую или каждый отдельно.
Можно передавать как различные параметры аутентификации, так и параметры, специфичные для загрузчиков (см. пример ниже).


#### `-q,--query-parameter <arg>`
Дополнительные query-параметры запроса задаются в формате `ключ=значение` через запятую или каждый отдельно (см. пример ниже).
query-параметры также можно задавать в параметре `-u` (см. примеры ниже).


#### `-s,--source <arg>`
Источник запуска модуля. Варианты: `os` (Linux shell), `mingw64` (Windows-эмулятор), `jenkins` (DOT job).


#### `-u,--url <arg>`
Endpoints для импорта через запятую.


### Примеры использования
Пример запуска с аутентификацией OTT с передачей параметров через переменные окружения:
```
export ottClientCer=/home/test/ott_test/ott_certstore.p12
export ottClientKeystore=/home/test/ott_test/ott_truststore.p12
export ottStoreSec=123456
export ottClientHosts=ott-service-mtls-test-stub.solution.sbt:443
export ottModuleID=test-module
export ottCliToolPath=/home/test/migration-D-02.001.00-392/ott-cli-tools-4.3.1-hf1-158.jar
export ottClientUrlTemplate="https://stub-host:stub-port/ott-service/rest/token"
sh /home/test/pipeline_dot/modules/importer/bin/importer -i vault -a ott -d /home/test/package/conf -u https://dot-module-test-service.solution.sbt/test-api -ch ufs-tenant=CORE -q file_name=%{fileNameWithExtension}%
```

Пример запуска с аутентификацией BASIC и mTLS с передачей параметров через переменные окружения и параметр `-p`:
```
export basicUsername=TEST
export basicPassword=TEST
sh /home/test/pipeline_dot/modules/importer/bin/importer -i cfga -a basic,mtls -d /home/test/package/conf -u https://dot-module-test-service.solution.sbt/test-api?file_name=%{fileNameWithExtension}% -ch ufs-tenant=CORE -p gatewayClientCer=/home/test/cert.pem -p gatewayClientKey=/home/test/key.pem -p gatewayClientKeystore=/home/test/keystore.pem
```

## Отладка
При возникновении проблем с импортированием данных через универсальный загрузчик, можно включить вывод дополнительных отладочных сообщений следующего содержания:
- вывод тела ответа от сервиса импорта;
- вывод информации по инициализации модуля импорта.

Чтобы включить вывод отладочных сообщений, необходимо:
- При использовании Deploy job выбрать в UI-интерфейсе сценарий развертывания (playbook) **DEBUG**.
- При использовании модуля из командной строки выставить переменную окружения `IMPORTS_LOG_LEVEL=DEBUG`:
    ```
    export IMPORTS_LOG_LEVEL=DEBUG
    ```

## Механизм отката (rollback) для универсального загрузчика

### Общие сведения

По умолчанию импортирование данных через универсальный загрузчик не требует отката, так как добавление новых сущностей или параметров не влияет на корректную работу уже существующих версий. Тем не менее, если на уровне окружения (стенда) в environment.json флаг `envRollback` установлен в значение `true`, могут использоваться сценарии автоматического отката:
* AUTO_ROLLBACK_OPENSHIFT
* AUTO_ROLLBACK_VM_WAS


При возникновении ошибки и срабатывании отката окружения система откатывает конфигурации, а также выполняет откат для универсального загрузчика, если для него указан параметр отката `rollbackDataDir`.
> Внимание! Если `rollbackDataDir` не задан, то для конкретного универсального загрузчика откат выполняться не будет, даже если включен общий механизм отката.

### Условие включения отката

Чтобы система начала выполнять откат, должны выполняться следующие условия:

- **Включен режим бэкапа и отката:**
  В файле environment.json с помощью параметра `envRollback=true` разрешен откат.

- **Определена “стабильная” (предыдущая) версия дистрибутива:**
  Откат возможен только при наличии версии, к которой система может вернуться. Если она не определена или совпадает с текущей версией, автоматический откат не запускается.

- **Произошла ошибка:**
  Откат срабатывает автоматически при сбое выполнения “обязательного” сценария.

- Для универсального импорта задан параметр `rollbackDataDir`.

### Сохранение конфигурации (бэкап)

При запуске сценария система сохраняет текущее содержимое конфигурационных файлов (как для сервисов Kubernetes/Openshift/VM-WAS, так и для универсальных загрузчиков). Это делается в отдельной ветке в репозитории, которая создается по шаблону: `backup/<имя-сценария>`.
Например, если сценарий для Openshift называется OPENSHIFT_INSTALL, будет создана ветка backup/OPENSHIFT_INSTALL.

Для универсальных загрузчиков при наличии хотя бы одного универсального загрузчика с `rollbackDataDir` создается единая резервная ветка`backup/allImports`.
В эту ветку загружаются текстовые файлы, нужные для восстановления.

**Что именно сохраняется**

* Шаблонизируемые файлы конфигураций;
* Содержимое директории ansible или аналогичной рабочей папки (кроме бинарных данных);
* Для универсальных загрузчиков — файлы в каталоге `rollbackDataDir`.

Файлы копируются в специальную временную директорию, а затем загружаются в ветку вида backup/<...> с сообщением, содержащим информацию о версии дистрибутива и номере сборки. По завершении временные директории удаляются.

### Восстановление конфигурации при откате

Если при выполнении сценария произошел сбой и условия отката выполняются, Platform V DevOps Tools (DOT), система выполняет следующие шаги:
1. Определяет, в какую ветку был сохранен бэкап (например, backup/allImports для универсальных загрузчиков).
2. Клонирует данные из резервной ветки в рабочую директорию.
3. Восстанавливает файлы в том виде, в котором они находились до начала обновления.

Таким образом для универсальных импортов при наличии нескольких сервисов с откатом сразу восстанавливается ветка backup/allImports. Каждый импорт-сценарий берет нужные файлы из восстановленной директории и выполняет их повторно (возврат к предыдущей версии).

### Резюме по настройкам для отката

Чтобы настроить механизм отката, необходимо:
1. Включить флаг отката (`envRollback=true`) в environment.json.
2. Убедиться, что определена предыдущая (стабильная) версия.
3. Для универсального загрузчика добавьте (или расширьте) настройки в секции `playbooks_import`:
   ```
   "playbooks_import": {
      "IMPORT_<ИМЯ_СЕРВИСА>_PARAMS": {
         "id": 1, 
         "dataDir": "myServiceData",
         "rollbackDataDir": "myServiceData_old"
         "description": "Импорт"
      }
   }
   ```
4. Разместите файлы, которые требуются для возврата к предыдущей версии, в `rollbackDataDir`. Они будут шаблонизироваться перед импортом аналогично файлам из `dataDir`.

Файлы из директории, указанной в параметре `rollbackDataDir`, шаблонизируются с использованием того же набора параметров, что и файлы из `dataDir`, включая параметры из поддиректории `parameters`. При этом структура `rollbackDataDir` не требует наличия поддиректорий `templates` или `parameters` - все файлы должны находиться в корне указанной директории.
