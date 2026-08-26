# Развертывание в Kubernetes/OpenShift 

## Настройка развертывания в Kubernetes/OpenShift в Deploy job

:::{note}
В данном документе описывается только настройка функциональности развертывания в Kubernetes/OpenShift. Процесс первичной настройки **Deploy job** компонента Deploy tools (CDJE) описан в [отдельной инструкции](../../installation-guide/installation.md).
:::

**Пререквизиты:**

1. Выполнена первичная настройка **Deploy job**, в том числе настроены необходимые для ее работы **Jenkins Credentials** или
   [интеграция с HashiCorp Vault](../../CDJE-hashicorp-integration/hashicorp-integration-setup.md).
2. В репозитории **common** в файле **_subsystems.json_** настроена используемая подсистема.

Для настройки функциональности развертывания дистрибутивов в Kubernetes/OpenShift необходимо в репозитории **common** используемой среды: 
1. В файле **_environment.json_** настроить отображение настроек (чекбоксов) в UI **Deploy job**, а также настроек
   работы функциональности.
2. В файле **_multiclusters.json_** заполнить координаты доступов к кластерам Kubernetes/OpenShift, включая прочие
   кластероспецифичные параметры.
3. В файле ***environment_vault.conf*** заполняются средоспецифичные чувствительные параметры
   (см. [Шаблон формирования credentials из секретов HashiCorp Vault](../../CDJE-hashicorp-integration/vault-conf.md)), на которые ведут ссылки из дистрибутивов сервисов (т.е. список таких параметров к заполнению определяется
   командой, составляющей конфигурации развертывания в дистрибутиве сервиса и должны быть описаны в инструкции по
   установке этого дистрибутива).

Ниже описаны инструкции по заполнению указанных файлов.

### Заполнение настроек в environment.json

Основной конфигурационный файл **Deploy job**, расположенный в **common** репозитории каждой среды и служащий для включения/выключения различных функциональных возможностей Deploy job и их настроек.

Содержимое данного файла можно разделить на 2 части:

1. `__default` — данная часть **Перезаписывается** при каждой миграции релиза пайплайна. В случае, если в данную часть записываются
  собственные значения, они будут действовать до следующей миграции.

2. Секция стенда (в настройках это параметр **ENVIR**).

   Например, `"mmv": { ... } | "ift": { ... } | "psi": {
     ... })` — секция для переопределения параметров по умолчанию. Данная секция никогда **Не перезаписывается**. В случае, если необходимо изменить какой-либо параметр из секции `__default`, требуется скопировать переменную (в случае с объектами копировать необходимо весь объект, например, `"installer": { ... }`) в область стенда и переопределить значения уже там.

    Например, конструкция вида:

    ```json
    {
          "!__default": {
               "param1": "defaultValue"
           },
          "ift": {
              "param1": "newValue"
          }
    }
    ```

#### Назначение и применение параметров файла 

Параметры, указываемые при заполнении файла **_environment.json_**:

```json
{
  "__default": {
      "playbooks_fpi": {
        "OPENSHIFT_INGRESS_EGRESS_DEPLOY": {
          "id": 1,
          "description": "Развертывание ingress/egress в OpenShift"
        },
        "OPENSHIFT_DEPLOY": {
          "id": 2,
          "description": "Развертывание в OpenShift"
        },
        "AUTO_ROLLBACK_OPENSHIFT": {
          "id": 3,
          "description": "Запуск отката в случае ошибки развертывания в Openshift"
        }
      },
      "playbooks_extra": {
        "DRY_RUN": {
          "id": 3,
          "description": "DryRun развертывания дистрибутива приложения"
        }
      }
    },
  "dev_test": {
      /* ... */
      "disableCheckRequiredRights": true,                              // Отключение проверки наличия привилегий для развертывания
      "openshiftWaitForDeploySeconds": 600,                            // Ожидание поднятия Deployment/DeploymentConfig в секундах
      "openshiftWaitForDeployPollInterval": 30,                        // Интервал вывода информации в лог в секундах
      "openshiftRegistry": "<space>/public",                           // Адрес репозитория с docker образами
      "openShiftNewPasswords": "true",                                 // Переключатель (true/false) механизма разделения паролей OpenShift от сферы.
                                                                       // При активации этого флага, пароль для расшифровки _passwords.conf будет браться
                                                                       // из credentials.openshiftOpsPasswordsCred (описание параметра приводится ниже по списку)
      "openshiftMultiClusters": "true",                                // Переключатель (true/false) механизма для работы с несколькими кластерами.
                                                                       // При активации часть параметров OpenShift будет браться из файла multiClusters.json
      "openshiftDeploySteps": {                                        // Дополнительные настройки шагов сборки
        "deployProtocol": true,                                        // Флаг включения/выключения сохранения протокола выполнения сборки в описании сборки в Jenkins
        "archiveConfigs": true,                                        // Флаг включения/выключения сохранения в артефактах сборки используемых для развертывания манифестов и конфигурационных файлов
        "postCheckConfigs": true                                       // Флаг включения/выключения валидации манифестов после шаблонизации
      },
      "openShiftPostCheck": true,                                      // Флаг включения/выключения валидации манифестов после шаблонизации.
                                                                       // Важно: Проверка выполняется в любом случае:
                                                                       // false — проверка будет запускаться во время шаблонизации,
                                                                       // true — проверка будет запускаться после валидации конфигурационных файлов
      "kubeDeploySafeMode": "false",                                   // Флаг проверки иммутабельности критичных полей Kubernetes/ОpenShift-конфигураций Istio
      "kubePrecheck": "warning",                                       // Флаг включения/выключения валидации конфигураций дистрибутива Kubernetes/ОpenShift и валидации имен .conf-файлов; fail/warning/off-режимы
      "credentials": {
        "openshiftOpsPasswordsCred": "vault_cred_openshift_ops",       // Пароль для дешифрования _passwords.conf openssl. Используемый алгоритм openssl = aes-256-cbc"
      }
    }
  }
 }
```

#### Повторные попытки подключения к кластеру при сбоях

В случае возникновения временных сетевых проблем или кратковременной недоступности кластера Kubernetes может потребоваться повторная попытка выполнения запроса. Для настройки автоматического механизма повторных попыток добавьте следующий параметр в файл **_environment.json_**:

```json
{
  "_k8sRequestRetryCount": 3
}
```

В данном случае будут выполнены 3 попытки с интервалом в 5 секунд между ними. Интервал не настраивается и остается фиксированным.

:::{warning}
Рекомендуется использовать данную настройку только для обработки временных ошибок. Если проблема сохраняется, рекомендуется провести диагностику состояния кластера и сети.
:::

### Гранулярное развертывание

Существует возможность настройки возможность развертывания отдельных типов манифестов в блоке `playbooks_fpi`:

```json
"OPENSHIFT_INGRESS_DEPLOYMENT": {
  "id": 23,
  "description": "Развертывание ingress Deployment в OpenShift"
},
"OPENSHIFT_INGRESS_SERVICE": {
  "id": 24,
  "description": "Развертывание ingress Service в OpenShift"
},
"OPENSHIFT_INGRESS_GATEWAY": {
  "id": 25,
  "description": "Развертывание ingress Gateway в OpenShift"
},
"OPENSHIFT_INGRESS_ENVOYFILTER": {
  "id": 26,
  "description": "Развертывание ingress EnvoyFilter в OpenShift"
},
"OPENSHIFT_INGRESS_VIRTUALSERVICE": {
  "id": 27,
  "description": "Развертывание ingress VirtualService в OpenShift"
},
"OPENSHIFT_INGRESS_ROUTE": {
  "id": 28,
  "description": "Развертывание ingress Route в OpenShift"
},
"OPENSHIFT_INGRESS_DSR": {
  "id": 29,
  "description": "Развертывание ingress DestinationRule в OpenShift"
},
"OPENSHIFT_EGRESS_DEPLOYMENT": {
  "id": 30,
  "description": "Развертывание egress Deployment в OpenShift"
},
"OPENSHIFT_EGRESS_SERVICE": {
  "id": 31,
  "description": "Развертывание egress Service в OpenShift"
},
"OPENSHIFT_EGRESS_GATEWAY": {
  "id": 32,
  "description": "Развертывание egress Gateway в OpenShift"
},
"OPENSHIFT_EGRESS_SERVICEENTRY": {
  "id": 33,
  "description": "Развертывание egress ServiceEntry в OpenShift"
},
"OPENSHIFT_EGRESS_VIRTUALSERVICE": {
  "id": 34,
  "description": "Развертывание egress VirtualService в OpenShift"
},
"OPENSHIFT_EGRESS_ENVOYFILTER": {
  "id": 35,
  "description": "Развертывание egress EnvoyFilter в OpenShift"
},
"OPENSHIFT_EGRESS_DSR": {
  "id": 36,
  "description": "Развертывание egress DestinationRule в OpenShift"
},
"OPENSHIFT_ISTIO_CERTS": {
  "id": 37,
  "description": "Развертывание istio сертификатов в OpenShift"
},
"OPENSHIFT_DEPLOY_DC": {
  "id": 38,
  "description": "Развертывание deploymentConfig'ов (не istio)"
},
"OPENSHIFT_DEPLOY_SVC": {
  "id": 39,
  "description": "Развертывание Service'ов (не istio)"
},
"OPENSHIFT_DEPLOY_HPA": {
  "id": 40,
  "description": "Развертывание HPA (не istio)"
},
"OPENSHIFT_DEPLOY_ROUTE": {
  "id": 41,
  "description": "Развертывание Route'ов (не istio)"
},
"OPENSHIFT_DEPLOY_SECRETS": {
  "id": 42,
  "description": "Развертывание Secret'ов (не istio)"
},
"OPENSHIFT_DEPLOY_CONFIGMAPS": {
  "id": 43,
  "description": "Развертывание Configmap'ов (не istio)"
},
"OPENSHIFT_INGRESS_EGRESS_CONFIGMAP": {
  "id": 44,
  "description": "Развертывание istio Configmap'ов"
},
"OPENSHIFT_DEPLOY_CR": {
  "id": 45,
  "description": "Развертывание Custom Resources"
}
```

### Заполнение настроек в файле multiclusters.json

Файл _**multiclusters.json**_ является основным конфигурационный файлом для настройки Kubernetes/OpenShift `endpoints` для компонента CDJE.
Главная функция данного файла — осуществлять установку Kubernetes/OpenShift сразу в несколько кластеров. 
При этом заполняются координаты доступов к кластерам Kubernetes/OpenShift и прочие кластероспецифичные параметры, которые в последствии можно использовать в шаблонах манифестов в дистрибутивах.

В данном файле значения могут быть как в виде текста, так и в виде формул (groovy(DEPRECAATED), Ansible, Jinja), которые раскрываются во время развертывания.

Например, вариант подстановки имени проекта из **_custom_property.yml_** (Jinja2-шаблон):

```json
"namespace": "{%- if openshift is defined  and  openshift['project'] is defined  -%} {{openshift.project}} {%-else-%} dummy1 {%- endif -%}",
```

:::{warning}
GROOVY-вариант считается устаревшим (deprecated). Используйте вариант формул через Ansible, Jinja.
:::

Вариант подстановки значений из файла **_subsystems.json_** (или **_environment.json_**), значения могут рекурсивно ссылаться на другие формулы.

В **_multiCluster.json_** формула:

```json
"namespace": "{{ fpConfig.openshiftProjectName }}"
```

где `fpConfig` — параметр конкретного приложения из **_subsystems.json_**.

В **_environment.json_** (в __default) тоже формула:

```json
    "namespace": "{{ (fpConfig.projectMapping[fpConfig.sectorId].ci + '-clusterForReplace-' + 'v4-fl-iftts-' + fpConfig.projectMapping[fpConfig.sectorId].sector  + '-' + configEnv.block + '-' + fpConfig.fpi_name) | lower | replace('_', '-') }}",
    "projectMapping": {
      "CORE": {
        "ci": "ci01915502",
        "sector" : "core"
      },
```

где `configEnv` — параметр стенда из **_environment.json_**.

Подробнее про шаблонизацию можно прочитать в разделе [Шаблонизация манифестов](k8s_templatizing-manifests.md).

При необходимости для конкретного приложения можно переопределить формулу в разделе **_subsystem.json_** данного приложения.

При необходимости пользователь может создать свои переменные с произвольным названием и значением в файлах **_subsystems.json_** и **_environment.json_** и использовать эти переменные как источник данных для **_multiclusters.json_**.

Пример использования задания переменной в **_subsystems.json_**:

```json
{
    "EXAMPLE_FP": {
         "myCustomParams": "myCustomValue"
     }
}
```

После чего пользователь может использовать их в **_multiclusters.json_**:

```json
{
    "datacenters": {
        "cluster1": {
             "namespace": "{{fpConfig.myCustomParams}}"
          }
     }
}
```

#### Описание параметров файла

Пример заполнения параметров в файле **_multiclusters.json_** :

```json
{
"datacenters": {
    "megacod": {
        "apiServer":                             // адрес кластера1
        "tokenCred"                              // имя Jenkins Credential, содержащего токен авторизации кластера1. Используется для доступа к API OpenShift
        "namespace"                              // имя проекта в OpenShift в кластере1
        "openshiftAppsDomain"                    // суффикс домена для сервисов кластера1
        "webConsole"                             // ссылка на кластер1 для формирования корректной ссылки на проект в описании Deploy job
        "newIngressEntry"                        // Параметр, содержащий формулу, генерирующую ссылку для route манифеста
    },
    "skolkovo": {
        "apiServer"                              // адрес кластера2
        "tokenCred"                              // имя Jenkins Credential, содержащего токен авторизации кластера_2. Используется для доступа к API OpenShift
        "namespace"                              // имя проекта в OpenShift в кластере2
        "openshiftAppsDomain"                    // суффикс домена для сервисов кластера2
        "webConsole"                             // ссылка на кластер2 для формирования корректной ссылки на проект в описании Deploy job
        "newIngressEntry"                        // Параметр, содержащий формулу, генерирующую ссылку для route манифеста
    }
  }
}
```

#### Пример заполнения multicluster.json

**_multicluster.json_**:

```json
{
  "datacenters": {
    "sk": {
      "apiServer": "https://api.openshift.domain.ru:6443",
      "newIngressEntry": "route-fpName-openshift.domain.ru",
      "namespace": "namespace",
      "tokenCred": "dev-stage_token_cred",
      "openshiftAppsDomain": "apps.openshift.domain.ru",
      "webConsole": "https://console-openshift-console.apps.openshift.domain.ru/k8s/cluster/projects",
    }
  }
}
```

### OVERRIDES — механизмы развертывания

Для создания дистрибутива, который можно было бы разворачивать как в OpenShift, так и в Kubernetes, существует механизм _override_ файлов
манифестов. О подготовке такого дистрибутива можно почитать в инструкции [Настройка конфигураций и расположение манифестов в дистрибутиве](k8s-configs-setup-and-manifests-arrangement.md).

При настройке в файле **_multiClusters.json_** необходимо указать тип кластера, которому будет соответствовать название одной из подпапок в `/overrides`, что и в дистрибутиве.
При развертывании файлы из `/overrides/<clusterType>` заменят (в случае совпадения имен) и дополнят файлы из папки `/base`.
Если тип кластера не указан, то развертывание будет производиться только из папки `/base`.
На данный момент кластеры **OpenShift** носят метку `openshift`.

Таким образом, развертывание папки `/base` осуществляется всегда и в ней необходимо хранить конфигурации специфичные только для **Kubernetes**, а в папке `overrides/openshift` — конфигурации, специфичные для OpenShift — они заменят/дополнят конфигурации из `/base`.

### Подготовка файла multiClusters.json

При использовании механизма **OVERRIDES** в файле **_multiClusters.json_** для каждого кластера добавляется поле `overrides`.
Если по умолчанию конфигурации для Kubernetes находятся в `k8s/base`, а в `k8s/overrides/openshift` — OpenShift-специфичные конфигурации,
то в описании Kubernetes-кластера должно быть поле `"overrides": []`, а для OpenShift-кластера — `"overrides": ["openshift"]`.

**Пример описания Kubernetes и OpenShift-кластеров:**

**_override-multicluster.json_**:

```json
{
"datacenters": {
    "openshift-cluster": {
        "apiServer": "https://api.openshift.domain.ru:6443",
        "tokenCred": "dev-stage_ose_token_cred",
        "namespace": "namespace",
        "newIngressEntry": "route-fpName-openshift.domain.ru",
        "openshiftAppsDomain": "apps.openshift.domain.ose.ru",
        "webConsole": "https://console-openshift-console.apps.openshift.domain.ru/k8s/cluster/projects",
        "overrides": ["openshift"]                                  // Секция, определяющая тип кластера. В примере тип определен как — Openshift
    },
    "k8s-cluster": {
        "apiServer": "https://api.k8s.domain.ru:6443",
        "tokenCred": "dev-stage_k8s_token_cred",
        "namespace": "k8s_namespace",
        "newIngressEntry": "route-fpName-k8s.domain.k8s.ru",
        "openshiftAppsDomain": "apps.openshift.domain.k8s.ru",
        "overrides": [""]                                             // Пустой overrides определяется пайплайном как k8s
        }
    }
}
```

:::{warning}
`overrides=[""]` не позволяет установить конфигурационные файлы из `/overrides/*`, только из `k8s/base/`.
Запись `"overrides": []` равнозначна отсутствию параметра, в таком случае будет взято значение `overrides` по умолчанию -> `"overrides": ["openshift"]`.
При этом будут установлены конфигурационные файлы из `k8s/overrides/openshift`.
Если же задан `"overrides": [<override_name>]`— будут установлены конфигурационные файлы из `overrides/<override_name>`.
При этом файлы из `overrides/<override_name>` перезапишут файлы в `k8s/base/`, если они имеют одинаковые имена в директориях `overrides/<override_name>` и `k8s/base/`.
:::

### Заполнение файла _passwords.conf

#### Пример заполнения

```
some.secrets.param1=<secret_pass>
some.secrets.param2=<secret_pass2>

# example jdbc/ufsbs/log
jdbc.ufsbs_log.user=<secret_pass>
jdbc.ufsbs_log.password=<secret_pas>
```

## FAQ

### Подготовка Deploy job

### Пререквизиты

#### Настройка доступов

+ Наличие технологической учетной записи (ТУЗ) с доступом к инструментам **Nexus**, **GitLab/Bitbucket**, **Jenkins** (как минимум возможность авторизации, чтения).
+ Созданная проектная область в GitLab/Bitbucket.

Необходимые доступы для ТУЗ:

* Доступ к созданной в GitLab/Bitbucket проектной области.
* Доступ к релизным репозиториям:
  * Пайплайна: _ci00380023_efs_pipeline_ (чтение);
  * Скриптов **Ansible** _ci00380023_efs_scripts_ (чтение).
 
Доступ к репозиториям хранилища **Nexus**:

В репозитории Nexus необходимо получить доступ на чтение к следующим служебным компонентам CDJE:
+ _CI01027902_AS_EFS_Installer.Base_ — содержит глобальные настройки и утилиты;
+ _CI01027846_AS_EFS_Installer.Migration_ — содержит различные утилиты, такие как утилита миграции, утилита валидации и пр.;
+ _CI01027901_AS_EFS_Installer.Common_ — содержит базовые глобальные настройки (отличные от `Base`).
 
А также доступ к другим дистрибутивам, в числе которых:
+ Дистрибутив(ы) функционального приложения, установка которых будет производиться (один или более). Например: *CI00749854_AS_EFS_DICTIONARY*, *CI00749701_EFS_ERROR*, ...;
+ Дистрибутив **common** (необязателен) в соответствии с решением/продуктом (solution), в рамках которого будет производиться развертывание (установка) приложений;
+ Доступ к Jenkins с возможностью создания директорий, job, secret.


#### Создание репозитории в созданной раннее проектной области BitBucket

Идентификаторы для создания репозитория.

Системные элементы, необходимые при формировании имени репозиториев:

| Элемент       | Описание                                                                                                                                                                  |
| ------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `CE`          | Необязательный, банковский идентификатор продукта                                                                                                                         |
| `SUBDIVISION` | Необязательный, идентификатор принадлежности к определенному подразделению/трайбу                                                                                         |
| `CHANNEL`     | Канал/сегмент/solution/monosolution, в топологии которого производится установка <br> Например: **ukofl**, **ukoul**, **emp**, **std**                                    |
| `REPO_NAME`   | Наименование репозитория конфигурации приложения. Невозможно использование зарезервированных имен для создания репозиториев конфигурации приложения: `common`, `pipeline` |
| `ENVIR`       | Наименование стенда/среды. <br> Например: **dev**, **mmv**, **ift**, **psi**, **prom**                                                                                    |

:::{warning}
В каждый из созданных репозиториев необходимо осуществить инициализационный коммит, например: добавить файл _readme.md_ и выполнить `push`.
:::

+ В Jenkins создать следующий набор credentials:
    + `Username with password` — Логин + пароль УЗ (учетной записи) для работы с API Nexus, Bitbucket, Jenkins.
      В качестве ID необходимо указать `user_pass_tech`;
    + `SSH with private key` — УЗ для SSH доступа к Bitbucket.
      В качестве ID необходимо указать `git_ssh_tech`.
      В Bitbucket для ТУЗ-а добавить SSH public-key;
    + Secret Text cred — пароль для работы с файлами из common репозитория (_**_passwords.conf**_, _**secret.yaml**_).

### Настройка механизмов развертывания

Настройка механизмов развертывания производится в **common** репозитории.

Требуется настройка в части следующих конфигураций:

+ Настроить **_subsystem.json_** в common-репозитории.
+ Зашифровать и заполнить файл ***_password.conf***;
+ Заполнить необходимыми параметрами **_environment.json_**;
+ Настроить файл **_multiClusters.json_**.

## Файл _passwords.conf

Для работы с **Deploy job** файл _**_passwords.conf**_ должен быть зашифрован.

Данный файл выступает в роли хранилища секретных параметров: пароли от шлюзов, баз данных, OpenShift секреты.
Данный файл (являясь заменой или дополнением к файлу _**secret.yml**_) хранится на стенде в формате **OpenSSL**
и шифруется с сервера/рабочей машины, на котором установлен **OpenSSL**. На стенде для зашифровки и расшифровки
используется инструмент **Jenkins Secret Text**.

Для использования кастомного названия ID credentials для расшифровки файла **_passwords.yml_**
необходимо также произвести дополнительную настройку в файле _**environment.json**_ используемого стенда.
В частности, перенести блок `"credentials"` в секцию среды и сменить значение у ключа `"openshiftOpsPasswordsCred"`.

:::{note}
Например:
+ было: `"openshiftOpsPasswordsCred": "oldCredId"`;
+ стало: `"openshiftOpsPasswordsCred": "newCredId"`.
:::

1. Команда для шифрования файла:

    `openssl enc -aes-256-cbc -md md5 -salt -in _passwords_d.conf -out _passwords.conf`

    :::{warning} 
    Необходимо переименовать исходный файл с **_passwords.conf** на **_passwords_d.conf**.
    Это связано с тем, что команда **OpenSSL** не может записать результат своей работы в тот же файл, что указан на входе.
    :::

2. Команда для расшифровки файла:

    `openssl enc -aes-256-cbc -md md5 -salt -in _passwords.conf -out _passwords_d.conf -d`

**Пример заполнения файла:**

```
# Пароли, указанные здесь, перезапишут пароли, заданные в файле _global.conf
  
encMarker=<secret_pass>
  
jdbc.ufsDataSource.user=<secret_pass>
jdbc.ufsDataSource.password=<secret_pass>
  
# jdbc/ufsbs/log
jdbc.ufsbs_log.user=<secret_pass>
jdbc.ufsbs_log.password=<secret_pass>
  
# jdbc/autopay
jdbc.autopay.user=<secret_pass>
jdbc.autopay.password=<secret_pass>
  
# jdbc/ufsbs/storage
jdbc.ufsbs_storage.user=<secret_pass>
jdbc.ufsbs_storage.password=<secret_pass>
  
# jdbc/ufs-platform-app/config
jdbc.ufs-platform-app_config.user=<secret_pass>
jdbc.ufs-platform-app_config.password=<secret_pass>
  
# jdbc/pprbaqn
jdbc.pprbaqn.user=<secret_pass>
jdbc.pprbaqn.password=<secret_pass>
  
# jdbc/efs
jdbc.efs.user=<secret_pass>
jdbc.efs.password=<secret_pass>
  
# jdbc/nsi
jdbc.nsi.user=<secret_pass>
jdbc.nsi.password=<secret_pass>
  
# jdbc/UfsErrorDataSource
jdbc.UfsErrorDataSource.user=<secret_pass>
jdbc.UfsErrorDataSource.password=<secret_pass>
  
# jdbc/UfsHintDataSource
jdbc.UfsHintDataSource.user=<secret_pass>
jdbc.UfsHintDataSource.password=<secret_pass>
  
# jdbc/fsDict
jdbc.fsDict.user=<secret_pass>
jdbc.fsDict.password=<secret_pass>
  
# jdbc/branch
jdbc.branch.user=<secret_pass>
jdbc.branch.password=<secret_pass>
  
# jdbc/universalStorage
jdbc.universalStorage.user=<secret_pass>
jdbc.universalStorage.password=<secret_pass>
  
# jdbc/ufs-report/datasource
jdbc.datasource.user=<secret_pass>
jdbc.datasource.password=<secret_pass>
  
# jdbc/ufs-report/logger
jdbc.ufsReportLogDataSource.user=<secret_pass>
jdbc.ufsReportLogDataSource.password=<secret_pass>
  
# jdbc/ufs-security/dataSource
jdbc.UfsSecurityDataSource.user=<secret_pass>
jdbc.UfsSecurityDataSource.password=<secret_pass>
  
# jdbc/ufs-security/logger
jdbc.ufsSecurityLogDataSource.user=<secret_pass>
jdbc.ufsSecurityLogDataSource.password=<secret_pass>
  
# jdbc/UFSLG
jdbc.UFSLG.user=<secret_pass>
jdbc.UFSLG.password=<secret_pass>
  
# jdbc/UFEDB
jdbc.UFEDB.user=<secret_pass>
jdbc.UFEDB.password=<secret_pass>
  
# jdbc/UFSSYS
jdbc.UFSSYS.user=<secret_pass>
jdbc.UFSSYS.password=<secret_pass>
  
# jdbc/logDb
jdbc.logDb.user=<secret_pass>
jdbc.logDb.password=<secret_pass>
  
# jdbc/UfsSupServiceDataSource
jdbc.UfsSupServiceDataSource.user=<secret_pass>
jdbc.UfsSupServiceDataSource.password=<secret_pass>
  
# jdbc/UFEDB
#jdbc.UFEDB.user=<secret_pass>
#jdbc.UFEDB.password=<secret_pass>
  
# jdbc/SUP
jdbc.SUP.user=<secret_pass>
jdbc.SUP.password=<secret_pass>
  
# jdbc/ufsAuditDS
jdbc.ufsAuditDS.user=<secret_pass>
jdbc.ufsAuditDS.password=<secret_pass>
  
# jdbc/ufsAuditPlDS
jdbc.ufsAuditPlDS.user=<secret_pass>
jdbc.ufsAuditPlDS.password=<secret_pass>
  
# jdbc/ufsLoggerDS
jdbc.ufsLoggerDS.user=<secret_pass>
jdbc.ufsLoggerDS.password=<secret_pass>
  
# jdbc/ufsLoggerDS
jdbc.ufsLoggerPlDS.user=<secret_pass>
jdbc.ufsLoggerPlDS.password=<secret_pass>
  
# LDAP2
ldap2.ldap_1.bindPassword=<secret_pass>
  
# LTPA
ltpa.password=<secret_pass>
 
# Password for admin DB
EFS_DB_ADMIN=UFSADMIN
EFS_DB_PASS=
 
# Password for log DB
LOG_DB_ADMIN=UFE_ADMIN
LOG_DB_PASS=
 
# Password for monitor DB
MONITOR_DB_ADMIN=MONITOR
MONITOR_DB_PASS=
 
# Password for ARCH DB
ARCH_DB_ADMIN=ARCH
ARCH_DB_PASS=
 
# Password for audit DB
AUDIT_DB_ADMIN=
AUDIT_DB_PASS=
 
# Password for audit-exporter PostgreSQL DB
AUDIT_POSTGRES_DB_ADMIN=
AUDIT_POSTGRES_DB_PASS=
 
# Password for cash DB
CACHE_DB_ADMIN=
CACHE_DB_PASS=
 
# Пароль к хранилищу ключей
# Данный пароль будет использоваться также при создании хранилища на другом сервере, при выполнении блока ssl.block.copy
# Раскомментировать и заполнять здесь в случае, если владельцы закрытого ключа администраторы АС, а не сотрудники SberInfra
#ssl.1.password=
#ssl.2.password=
#ssl.3.password=
#ssl.4.password=
#ssl.5.password=
 
# Пароль для хранилища JKS mq OpenShift
ssl.ose.keyStore.mq.password=
```
