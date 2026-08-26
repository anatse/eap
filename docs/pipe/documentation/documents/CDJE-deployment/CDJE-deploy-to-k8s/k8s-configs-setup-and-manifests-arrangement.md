# Настройка конфигураций и расположение манифестов в дистрибутиве

## Подготовка конфигураций развертывания 

Для возможности развертывания манифестов Kubernetes/OpenShift необходимо:

1. Выполнить настройки в файлах
   + `conf/distrib.yml`.
   + `conf/version.conf`.
2. Разместить шаблоны манифестов Kubernetes в `/conf/k8s/**/*.yaml`.

   При необходимости разместить дополнительные шаблоны переопределения в папке `/conf/k8s/overrides/**/*.yaml`

3. Разместить файлы параметров шаблонов в `/conf/config/parameters/*.conf`.

### Настройки в файле distrib.yml

Заполнение секции **`pipeline-extras`**:

```yaml
pipeline-extras:
    deploy-common-secrets: false        # Отключает централизованный (без использования шаблонов) deploy секретов (mq.jks & ingress/egress-сертификаты)
    deploy-common-configmaps: false     # Отключает автогенерацию ConfigMap из .conf-файлов
    filter-istio-se: false              # Отключает обработку ServiceEntry: добавление ignored хостов, удаление пустых плейсхолдеров, удаление повторяющихся портов
    filter-istio-vs: false              # Отключает удаление хостов с нераскрывшимися плейсхолдерами
```

Заполнение секции **`applications`**:

```yaml
applications:
  "<наименование deployment unit'a, должно совпадать с именем подпапки k8s/conf/base>":
    config_fp_name: '<префикс имени файлов параметров (.conf), которые располагаются в подпапке conf/config/parameters специфичных для этого deployment unit'a>'
...
  "deploymentUnit2":
    config_fp_name: 'ufs-file-transfer-listener'
```

### Настройки в файле version.conf

:::{warning} 
Данный файл обязателен к заполнению.
:::

Файл ***_version.conf*** предназначен для хранения различных служебных версий, таких как версия скриптов **Ansible**.

**Пример заполнения _version.conf_ :** 

<!-- start-version-conf -->

```
scriptsVersion=#410b72347d5
```

:::{warning}
Переменные в файле **_version.conf_** являются регистрозависимыми.
:::

<!-- end-version-conf -->

## Манифесты Kubernetes/OpenShift

В данном разделе описываются способы размещения шаблонов манифестов Kubernetes/OpenShift в дистрибутиве.

Все шаблоны манифестов должны располагаться в файлах YAML-формата и с расширением .yaml (не .yml). В каждом файле может
размещаться несколько манифестов одинакового kind с разделителем между ними `—` (стандартный разделитель YAML-файлов)

Для шаблонизации применяется синтаксис `jinja2`. Инструкции по шаблонизации и примеры приведены в разделе [Шаблонизация манифестов](k8s_templatizing-manifests.md).

Используемые в шаблонах параметры должны быть размещены в **_*.conf_** файлах в подпапке `conf/config/parameters` (пример
см. ниже).

:::{warning}
Обязательный состав манифестов, особенности их заполнения (обязательность параметров, обязательность их параметризации,
требования к именованию и т.д.) определяется внутренними стандартами и требованиями конкретного **Solution**.
:::

### Структура расположения манифестов Kubernetes/OpenShift в дистрибутиве

+ Любая подпапка `k8s/base/` из описанной далее структуры является опциональной (если отсутствуют манифесты, относящиеся к
  данной подпапке — создавать пустую папку для соответствия структуре не требуется);
+ В описании структуры присутствуют две условные группы "**манифесты настройки**" и "**манифесты развертывания**". При выполнении
  развертывания дистрибутива сперва будут применены манифесты **настройки**, а затем манифесты **развертывания**;
+ Также в описании структуры упоминается разделение на манифесты `deployment unit` и манифесты `istio` (отдельные подпапки).
  Данное разделение необходимо для возможности отдельного независимого развертывания или обновления `deployment unit` от
  конфигурации сети и наоборот;
+ Имеется разделение на общие манифесты и манифесты конкретного `deployment unit`. При выполнении
  развертывания будут применены общие манифесты + манифесты выбранного к развертыванию `deployment unit`;
+ Существующее разделение на каталоги `k8s/base` и `overrides` применяется при выполнении развертывания: файлы из
  `k8s/base` будут дополнены файлами из `overrides/<имя переопределения>` + пересекающиеся по пути и имени файлы будут
  полностью переопределены аналогичными из `overrides/<имя переопределения>` (если в настройках стенда явно указана
  необходимость переопределения из `overrides/<имя переопределения>`). Таким образом можно собрать единый дистрибутив с
  манифестами для развертывания в Kubernetes + дополнительными манифестами для развертывания в OpenShift в папке
  `overrides/openshift`.

**Структура хранения манифестов Kubernetes/OpenShift в дистрибутиве:**

```
package/
└── conf/
    └── k8s/
        ├── base/
        │   ├── common/                                # Общие манифесты, которые будут устанавливаться как для приложения, так и для Istio
        │   ├── customresources/                       # CR-специфичные для окружения Kubernetes, общие для всех единиц развертывания
        │   │                                          # (манифесты из этого каталога будут развернуты только при выборе сценария (playbook) OPENSHIFT_DEPLOY)
        │   ├── configmaps/                            # ConfigMap манифесты настройки, общие для всех deployment unit'ов (DU) дистрибутива 
        │   │                                          # (манифесты из этого каталога будут развернуты только при выборе сценария (playbook) OPENSHIFT_DEPLOY)
        │   ├── secrets/                               # Secret/ExternalSecret манифесты настройки, общие для всех DU
        │   ├── <наименование deployment unit'a>/      # Папка с манифестами, специфичными для DU. Наименование должно соответствовать deploymentUnit секции applications distrib.yml
        │   │   ├── customresources/                   # CR-специфичные для окружения Kubernetes, для отдельных единиц развертывания
        │   │   ├── configmaps/                        # ConfigMap манифесты настройки данного DU
        │   │   ├── istio/                               # Манифесты Istio данного DU
        │   │   │   ├── customresources/                 # CR для Istio специфичные для окружения Kubernetes, для отдельных единиц развертывания
        │   │   │   ├── config/                          # Манифесты настройки Istio
        │   │   │   │   ├── egress/                      # Манифесты настройки Istio Egress (например: ConfigMap, Route, VirtualService, etc)
        │   │   │   │   │   └── ...                        # Опционально. Подпапки манифестов настройки Istio Egress. Имена подпапок не регламентированы
        │   │   │   │   └── ingress/                     # Манифесты настройки istio ingress (например: ConfigMap, Route, VirtualService, etc)
        │   │   │   │       └── ...                        # Опционально. Подпапки манифестов настройки Istio Ingress. Имена подпапок не регламентированы
        │   │   │   └── deployments/                     # Манифесты развертывания Istio
        │   │   │       ├── egress/                      # Манифесты развертывания Istio Egress (например: Deployment)
        │   │   │       │   └── ...                        # Опционально. Подпапки манифестов развертывания Istio Egress. Имена подпапок не регламентированы
        │   │   │       └── ingress/                     # Манифесты развертывания Istio Ingress (например: Deployment)
        │   │   │           └── ...                        # Опционально. Подпапки манифестов развертывания Istio Ingress. Имена подпапок не регламентированы
        │   │   └── <whatever>.yaml                      # Манифесты развертывания данного DU, например, DeploymentConfig, Deployment и прочие
        │   └── istio/                                 # Манифесты Istio, общие для всех DU. Состав и назначение подкаталогов аналогичен описанным выше
        │       ├── customresources/                   # CR для Istio
        │       ├── secrets/                           # Secret/ExternalSecret манифесты для Istio
        │       ├── configmaps/                        # ConfigMap манифесты настройки, общие для Istio.
        │       ├── config/
        │       │   ├── egress/
        │       │   │   └── ...
        │       │   └── ingress/
        │       │       └── ...
        │       └── deployments/
        │           ├── egress/
        │           │   └── ...
        │           └── ingress/
        │               └── ...
        └── overrides/                                 # Папки переопределений файлов манифестов. С переопределяемыми файлами относительно `k8s/base`
            └── <имя переопределения>/                 # Подпапка с переопределения, например, openshift. Структура подпапок аналогична `k8s/base`
                ├── common/                            # Общие манифесты, которые будут устанавливаться как для приложения, так и для Istio
                ├── customresources/                   # CR
                ├── configmaps/
                ├── secrets/
                ├── istio/
                │   ...
                └── <deploymentUnit>/
                    ...
```

Также существует возможность размещения **манифестов** в такой **структуре**:

```

package/
└── conf/
        └── openshift/
            ├── common/                                # Общие манифесты, которые будут устанавливаться как для приложения, так и для Istio
            ├── customresources/                       # CR-специфичные для окружения Kubernetes, общие для всех единиц развертывания
            │                                          # (манифесты из этого каталога будут развернуты только при выборе сценария (playbook) OPENSHIFT_DEPLOY)
            ├── configmaps/                            # ConfigMap манифесты настройки, общие для всех deployment unit'ов (DU) дистрибутива (манифесты из этого каталога будут развернуты только при выборе сценария (playbook) OPENSHIFT_DEPLOY)
            │                                          # (манифесты из этого каталога будут развернуты только при выборе сценария (playbook) OPENSHIFT_DEPLOY)
            ├── secrets/                               # Secret/ExternalSecret манифесты настройки, общие для всех DU
            ├── <наименование deployment unit'a>/      # Папка с манифестами, специфичными для DU. Наименование должно соответствовать deploymentUnit секции applications distrib.yml
            │   ├── customresources/                   # CR-специфичные для окружения Kubernetes, для отдельных единиц развертывания
            │   ├── configmaps/                        # ConfigMap манифесты настройки данного DU
            │   ├── istio/                               # Манифесты Istio данного DU
            │   │   ├── config/                          # Манифесты настройки Istio
            │   │   │   ├── egress/                      # Манифесты настройки Istio Egress (например: ConfigMap, Route, VirtualService, etc)
            │   │   │   └── ingress/                     # Манифесты настройки Istio Ingress (например: ConfigMap, Route, VirtualService, etc)
            │   │   └── deployments/                     # Манифесты развертывания Istio
            │   │       ├── egress/                      # Манифесты развертывания Istio Egress (например: Deployment)
            │   │       └── ingress/                     # Манифесты развертывания Istio Ingress (например: Deployment)
            │   └── <whatever>.yaml                      # Манифесты развертывания данного DU, например, DeploymentConfig, Deployment и прочие
            └── istio/                                 # Манифесты Istio, общие для всех DU. Состав и назначение подкаталогов аналогичен описанным выше
                ├── secrets/                           # Secret/ExternalSecret манифесты для Istio
                ├── configmaps/                        # ConfigMap манифесты настройки, общие для Istio.
                ├── config/
                │   ├── egress/
                │   └── ingress/
                └── deployments/
                    ├── egress/
                    └── ingress/
```

### Conf-файлы параметров

Все параметры, используемые в шаблонах манифестов, должны быть описаны в _conf_ файлах (формат `java properties`, `key=value`) и размещены в дистрибутиве в папке `/conf/config/parameters/*.conf`.

**Пример манифеста `/conf/k8s/base/service/dc.yaml`:**

```yaml
kind: DeploymentConfig
...
spec:
  replicas: {{ lookup('custom_vars','devops-test-fp.ose.replica') }}
...
```

**Пример файла параметров /conf/config/parameters/devops-test-fp-service.mainConfig.conf:**

```
...
devops-test-fp.ose.replica=2
...
```

Параметры из `*.conf` файлов могут ссылаться на глобальные параметры стенда (состав и именование которых определяет администратор сопровождения и/или архитектор решения/продукта, и/или архитектор инсталляции и прочие заинтересованные лица).

**Пример файла параметров `/conf/config/parameters/devops-test-fp-service.mainConfig.conf`:**
```
devops-test-fp.ose.replica={{ lookup('custom_vars', 'global.ose.replica') }}

```

К наименованию `conf` файлов предъявляются следующие **обязательные** требования:

Начало имени файла должно соответствовать `fpi_name` (условный код используемой системы), при этом:
+ Если `conf` содержит в себе параметры, относящиеся ко всем шаблонам манифестов дистрибутива, то имя файла должно заканчиваться на `.all.conf`, т.е. итоговый паттерн именования файла `<fpi_name>*.all.conf`
+ Если `conf` файл содержит в себе параметры, относящиеся к шаблонам манифестов конкретного `deployment unit`, то имя файла должно начинаться со строки, которая указана в поле `config_fp_name` секции `application` в файле **_distib.yml_**. <br> Т.е. значение поля `config_fp_name` тоже должно начинаться с `fpi_name` и при этом быть длиннее **fpi-name** и быть уникальным в рамках секции `application` в **_distrib.yml_**. <br> Итоговый паттерн именования `conf` файла: `<config_fp_name>*.conf`.

:::{note}
Возможны **дополнительные** внутренние требования организации, использующей продукт Platform V DevOps Tools (DOT). Например, может дополнительно требоваться, чтобы, параметры, относящиеся к шаблонам манифестов Istio, располагались в отдельных CONF-файлах от файлов параметров шаблонов манифестов самого `deployment unit`. Пример таких дополнительных требований (дополнительных к тем обязательным, описанным выше):
+ Если `conf` содержит в себе параметры, относящиеся ко всем шаблонам **Istio** манифестов дистрибутива, то имя файла должно заканчиваться на `.istio.all.conf`, т.е. итоговый паттерн именования файла `<fpi_name>*.istio.all.conf`;
+ Если `conf` файл содержит в себе параметры, относящиеся к шаблонам **Istio** манифестов конкретного `deployment unit`, то имя файла должно начинаться со строки, которая указана в поле `config_fp_name` секции `application` в **_distib.yml_** и заканчиваться на`.istio.conf`. <br> Т.е. итоговый паттерн именования `conf` файла: `<config_fp_name>*.istio.conf`.
:::

**Пример заполнения секции `applications` в _distrib.yml_ :**

```yaml
applications:
  "service":
    config_fp_name: 'devops-test-fp-service'
  
  "listener":
    config_fp_name: 'devops-test-fp-listener'
```

**Пример структуры для сервиса с `fpi_name = devops-test-fp`:**

```
Структура расположения conf-файлов в дистрибутиве

├── conf
│   ├── config
│   │   └── parameters
│   │       ├── devops-test-fp.all.conf
│   │       ├── devops_test_fp.istio.all.conf
│   │       ├── devops-test-fp-listener.mainConfig.conf
│   │       ├── devops-test-fp-service.mainConfig.conf
│   │       ├── devops-test-fp-service.monitoringConfig.conf
│   │       ├── devops-test-fp-service.other.conf
```

## Преобразование conf-файлов в СonfigMap

Выполните настройку в **_distrib.yml_** следующим образом:

```yaml
pipeline-extras:
...
   deploy-common-configmaps: false
```

Пример шаблона загрузки conf-файла из репозитория среды в ConfigMap:

```yaml+jinja
apiVersion: "v1"
kind: "ConfigMap"
metadata:
name: "<имя ConfigMap>"
data:
{% set conf_keys = query('keys_from_conf', configFp.currentName + '/conf/config/parameters/<имя conf-файла>') %}
{% for key in conf_keys %}
{{ key }}: '{% if lookup('custom_vars', key) in [true,false,"true","false"] %}{{ lookup('custom_vars', key) | string | lower }}{% else %}{{ lookup('custom_vars', key) }}{% endif %}'
{% endfor %}
```

Пример результата исполнения шаблона:

```yaml
apiVersion: "v1"
kind: "ConfigMap"
metadata:
name: "<имя ConfigMap>"
data:
startManager.ose.ingress.ott.module.id: <CE_1>_<SUBDIVISION_1>_<CHANNEL_1>_<REPO_NAME_1>
startManager.ose.ingress.ott.service.cert.alias: ott-service
startManager.ose.ingress.ott.trustStorePath: /mnt/secrets/ott.jks
startManager.ose.istio.control-plane-project: <CE_2>-<SUBDIVISION_2>-<CHANNEL_2>_<REPO_NAME_2>
startManager.ose.istio.egress.common.internal-port: 7070
startManager.ose.istio.egress.deployment.spec.replicas: 1
startManager.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.cpu: 600m
startManager.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.memory: 1024Mi
startManager.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.cpu: 600m
startManager.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.memory: 1024Mi
startManager.ose.istio.egress.se.tcp.db.number: 1521
startManager.ose.istio.egress.se.tcp.kafka.number: 9092
startManager.ose.istio.envoy-image: registry.redhat.io/openshift-service-mesh/<...>
startManager.ose.istio.ingress.common.internal-port: 11443
startManager.ose.istio.ingress.deployment.spec.replicas: 1
startManager.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.cpu: 600m
startManager.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.memory: 1024Mi
startManager.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.cpu: 600m
startManager.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.memory: 1024Mi
startManager.ose.istio.ingress.route.spec.host.http.appFQDN: ufs-startmanager-http-unver-test.apps.<SUBDIVISION_3>-<CHANNEL_2>-<host-name>
startManager.ose.istio.ingress.route.spec.host.https.appFQDN: ufs-startmanager-unver-test.apps.<SUBDIVISION_3>-<CHANNEL_2>-<host-name>
```

## Подготовка дистрибутива с поддержкой интеграции с HashiCorp Vault

### Заполнение distrib.yml

В **_distrib.yml_** нужно:
+ заполнить строковый параметр `schemasVersion`, указав в нем полный релиз платформы (мажорную и минорную часть);
+ значение параметра `pipeline-extras: deploy-common-secrets` установить в `false`;
+ исключить секции `secrets` и `istio-secrets` или сделать их пустыми.

Пример:

```yaml
schemasVersion: r1.1.1

pipeline-extras:
  deploy-common-secrets: false
```

### Удаление из дистрибутива файлов secrets.yaml

> Здесь и далее в примерах с путями и именами файлов
> подразумевается новая структура каталогов (с оверрайдами)
> с использованием базового каталога. При использовании оверрайдов
> `package/conf/k8s/base` следует заменить
> на `package/conf/k8s/overrides/<override_name>`, а при использовании
> устаревшей структуры без оверрайдов — на `package/conf/openshift`.

В каталогах `package/conf/k8s/base/secrets` и `package/conf/k8s/base/istio/secrets`
не должно быть файлов `secrets.yaml` с манифестами типа **Secret**.
Вместо них должны быть файлы `externalSecrets.yaml`, содержащие манифесты **ExternalSecrets**.

### Добавление в дистрибутив манифестов SecretStore и ExternalSecret

Манифесты **SecretStore** должны содержаться в файле
`package/conf/k8s/base/common/secretStores.yaml`,
**ExternalSecret** для приложения — в файле
`package/conf/k8s/base/secrets/externalSecrets.yaml`
и **ExternalSecret**  для Istio — в файле
`package/conf/k8s/base/istio/secrets/externalSecrets.yaml`.

### Примеры манифестов

#### SecretStores (secretStores.yaml)

```yaml+jinja
{%- macro extract_host(p) -%}
  {{ p | regex_replace('^https?://([a-zA-Z0-9-_.]+)(:\\d+)?(/.+)?$', '\\1') }}
{%- endmacro -%}
# SecretStore для COMMON
apiVersion: external-secrets.io/v1beta1
kind: SecretStore
metadata:
  name: secret-store-common-kv
spec:
  provider:
    vault:
      server: ${global.hashicorp.hashiCorpUrl}
      path: ${global.hashicorp.opsPathCommon}
      version: "v1"
      auth:
        kubernetes:
          # Pattern string: auth/<тип>/<место>.
          mountPath: auth/os/{{ extract_host(lookup('custom_vars', 'global.multiClusters.openshiftCluster')) }}
 
          role: "auth-role-efsfl"
          serviceAccountRef:
            name: "default" # Для всех default, а для компонента защиты от внутренних отказов (ЗОВО, FPRT) - healthcheckmanagercluster
---
# SecretStore для блока
apiVersion: external-secrets.io/v1beta1
kind: SecretStore
metadata:
  name: secret-store-block-kv
spec:
  provider:
    vault:
      server: ${global.hashicorp.hashiCorpUrl}
      path: ${global.hashicorp.opsPath}
      version: "v1"
      auth:
        kubernetes:
          # Pattern string: auth/<тип>/<место>.
          mountPath: auth/os/{{ extract_host(lookup('custom_vars', 'global.multiClusters.openshiftCluster')) }}
 
          role: "auth-role-efsfl"
          serviceAccountRef:
            name: "default" # Для всех default, а для компонента защиты от внутренних отказов (ЗОВО, FPRT) - healthcheckmanagercluster
```

#### ExternalSecrets для Istio (externalSecrets.yaml Istio)

```yaml+jinja
# Для цепочек корневых сертификатов для egress
apiVersion: external-secrets.io/v1beta1
kind: ExternalSecret
metadata:
  name: external-secret-egressgateway-ca-certs.unver
spec:
  secretStoreRef:
    kind: SecretStore
    name: secret-store-common-kv
  target:
    name: egressgateway-ca-certs.unver
    creationPolicy: Orphan # константа "Orphan"
    template:
      engineVersion: v2
      type: Opaque # тип должен совпадать с типом текущего секрета (при работе без HashiCorp Vault), от этого зависит набор ключей и их имена в поле data ниже.
      data:
        root.crt: {% raw %}"{{ .certFileBase64 | b64enc }}"{% endraw %}
  data:
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        key: <...>
        property: <...>
---
# Для цепочек корневых сертификатов для egress (клиентский)
apiVersion: external-secrets.io/v1beta1
kind: ExternalSecret
metadata:
  name: external-secret-egressgateway-certs.unver
spec:
  secretStoreRef:
    kind: SecretStore
    name: secret-store-common-kv
  target:
    name: egressgateway-certs.unver
    creationPolicy: Orphan # константа "Orphan"
    template:
      engineVersion: v2
      type: Opaque # тип должен совпадать с типом текущего секрета (при работе без HashiCorp Vault), от этого зависит набор ключей и их имена в поле data ниже.
      data:
        tls.crt: <...>
        tls.key: <...>
  data:
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        key: <...>
        property: <...>
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        key: <...>
        property: <...>
---
# Для цепочек корневых сертификатов для ingress
apiVersion: external-secrets.io/v1beta1
kind: ExternalSecret
metadata:
  name: external-secret-ingressgateway-ca-certs.unver
spec:
  secretStoreRef:
    kind: SecretStore
    name: secret-store-common-kv
  target:
    name: ingressgateway-ca-certs.unver
    creationPolicy: Orphan # константа "Orphan"
    template:
      engineVersion: v2
      type: Opaque # тип должен совпадать с типом текущего секрета (при работе без HashiCorp Vault), от этого зависит набор ключей и их имена в поле data ниже.
      data:
        root.crt: <...>
  data:
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        key: <...>
        property: <...>
---
# Для цепочек корневых сертификатов для ingress (серверный)
apiVersion: external-secrets.io/v1beta1
kind: ExternalSecret
metadata:
  name: external-secret-ingressgateway-certs.unver
spec:
  secretStoreRef:
    kind: SecretStore
    name: secret-store-common-kv
  target:
    name: ingressgateway-certs.unver
    creationPolicy: Orphan # константа "Orphan"
    template:
      engineVersion: v2
      type: Opaque # тип должен совпадать с типом текущего секрета (при работе без HashiCorp Vault), от этого зависит набор ключей и их имена в поле data ниже.
      data:
        tls.crt: <...>
        tls.key: <...>
  data:
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        key: <...>
        property: <...>
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        key: <...>
        property: <...>
```

#### ExternalSecrets для прикладного приложения (externalSecrets.yaml app)

```yaml+jinja
# Для сертификата mq.jks
apiVersion: external-secrets.io/v1beta1
kind: ExternalSecret
metadata:
  name: external-secret-mq.jks.{{ lookup('custom_vars', 'distrib.release.version') }}
spec:
  secretStoreRef:
    kind: SecretStore
    name: secret-store-common-kv
  target:
    name: mq.jks.{{ lookup('custom_vars', 'distrib.release.version') }}
    creationPolicy: Orphan # константа "Orphan"
    template:
      engineVersion: v2
      type: Opaque # тип должен совпадать с типом текущего секрета (при работе без HashiCorp Vault).
      data:
        mq.jks: {% raw %}"{{ .jksFileBase64 | b64enc }}"{% endraw %}
        ssl.ose.keyStore.mq.password: {% raw %}"{{ .jksPassphrase }}"{% endraw %}
  data:
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        # Новая переменная в ssl.conf - ssl.ose.mq.keyStore.client.Certs
        key: <...>
        property: <...>
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        key: <...>
        property: <...>
---
# Для остальных секретов приложения
apiVersion: external-secrets.io/v1beta1
kind: ExternalSecret
metadata:
  name: external-secret-{{ lookup('custom_vars', 'fpi_name') | replace('_', '-') | lower }}.{{ lookup('custom_vars', 'distrib.release.version') }}
spec:
  secretStoreRef:
    kind: SecretStore
    name: secret-store-block-kv
  target:
    name: secret-{{ lookup('custom_vars', 'fpi_name') | replace('_', '-') | lower }}.{{ lookup('custom_vars', 'distrib.release.version') }}
    creationPolicy: Orphan # константа "Orphan"
    template:
      engineVersion: v2
      type: Opaque # тип должен совпадать с типом текущего секрета (при работе без HashiCorp Vault).
      data:
        jdbc.UFSPARAMS_CONFIG.user: <...>
        jdbc.UFSPARAMS_CONFIG.password: <...>
  data:
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        key: <...>
        property: <...>
    - secretKey: <...> # имя, которое будет использоваться в template
      remoteRef:
        key: <...>
        property: <...>
```

### Ссылки на релевантную документацию

[Настройка интеграции с HashiCorp](../../CDJE-hashicorp-integration/hashicorp-integration-setup.md)

[Работа с целевыми хранилищами секретов SecMan — PKI Secrets Engine + Active Directory Secrets Engine (AD Engine)](../../CDJE-hashicorp-integration/store.md)
