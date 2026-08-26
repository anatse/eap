# Инструменты валидации

## 1. Установка, пререквизиты

Для установки скопировать содержимое репозитория (например, `git clone`).

## 2. Общие сведения

Решение состоит из двух исполняемых файлов.
1. `jsoner.py` служит для подготовки файлов и каталогов к валидации по правилам.  
   Вывод представляет собой JSON-объект (см. структура JSON-объекта), содержащий как структуру каталога,
   так и структуру поддерживаемых файлов, приведенную в формат JSON.  

2. `cuevet*.sh` служит для выполнения валидации JSON-объекта по схемам CUE. 

Валидатор может быть запущен локально или в пайплайне.

Общая схема использования валидатора:

![](./resources/Qvalidate__qvalidate.jpg)


## 3. Запуск валидации

### 3.1 Поддерживаемые форматы

Возможна проверка конфигурационных файлов следующих форматов:
- JSON;
- YAML (.yaml, .yml);
- CONF (преобразование в древовидную структуру по точкам-разделителям);
- прочие (только простой текстовый тип).


### 3.2 Параметры запуска

#### jsoner.py:

`-h`, `--help` — Вывод справки.  
`--output OUTPUT`, `-o OUTPUT` — Запись результата в файл. Указывается имя файла для записи вывода результирующего JSON-объекта.  
`--project PROJECT`, `-p PROJECT` — Директория проекта. Указывается каталог, подаваемый на вход (см. [подготовка схем](#4-подготовка-схем-правила-валидации)).  
`--include_mask INCLUDE_MASK [INCLUDE_MASK ...]`, `-im INCLUDE_MASK [INCLUDE_MASK ...]` — Задать файлы для валидации по маске. Необходимо указывать маски через пробел, если их несколько. Фильтр применяется к полному пути файла. Только соответствующие файлы будут учитываться при построении результирующего JSON-объекта.    
`--exclude_mask EXCLUDE_MASK [EXCLUDE_MASK ...]`, `-em EXCLUDE_MASK [EXCLUDE_MASK ...]` — Задать файлы для исключения из валидации по маске. Необходимо указывать маски через пробел, если их несколько.  
`--verbose`, `-v` — Вывести подробную информацию.  
`--all_files`, `-a` — Собирать и систематизировать все файлы.  

Пример запуска:  
`./jsoner.py -p examples/test-2/ -im *deploymentConfigs/istio/*/ingress/* *deploymentConfigs/istio/*/egress/* -o test.json`

#### cuevet*.sh

Принимает два аргумента в следующем порядке:
`cuevet.sh arg1/ arg2`.  
`arg1` — Папка с правилами. В папке должны находиться файлы схем .cue (см. [подготовка схем](#4-подготовка-схем-правила-валидации)).  
`arg2` — Проверяемый json. Файл json должен содержать объект, выводимый jsoner.py.  
Модификация `cuevetds.sh` используется для анализа структуры каталога и адаптированного вывода ошибок.  
Модификация `cuevetfs.sh` используется для анализа структуры файлов и адаптированного вывода ошибок.

### 3.3 Использование в компоненте Deploy tools (CDJE)

В DOT валидатор можно встроить через точку расширения cmd (см. инструкцию для точек расширения).  
На момент запуска валидатора в рабочем пространстве (workspace) должны существовать файлы, подлежащие валидации.  
Путь к директории с файлами прописывается в строке запуска — элементе списка command точки расширения cmd.  
В примере путь вынесен в переменную окружения `$FP_PARAMS_DIR`.  
Директории со схемами должны существовать в рабочем пространстве (workspace) на момент запуска валидатора.  
В примере используется хранение как самого валидатора, так и схем в репозитории common.  
В примере путь вынесен в переменную окружения `$SCHEMAS_FOLDER`.  

Пример секции `"run"` в environment.json:

```json
{
   "ansible": [
      {
         "role": "{{ common_scripts_dir }}/command",
         "parameters": {
            "command_list": [
               "echo START: Старт этапа Валидация имен конфигурационных файлов",
               "python3 $QVALIDATE_FOLDER/jsoner.py -p $FP_PARAMS_DIR -o {{pwd}}/scmParamsDirectory.json -im *conf/config/parameters* ",
               "bash $QVALIDATE_FOLDER/cuevetds.sh $SCHEMAS_FOLDER {{pwd}}/scmParamsDirectory.json",
               "echo FINISH: Этап Валидация имен конфигурационных файлов завершен успешно"
            ]
         }
      }
   ]
}
```

Пример секции `"parameters"` в environment.json:

```json
{
    "QVALIDATE_FOLDER": "{{ common_repo }}/qvalidate",
    "SCHEMAS_FOLDER": "{{ common_repo }}/qvalidate/rules/conf-patterns/",
    "FP_PARAMS_DIR": "{{ fp_repo }}/conf/config/parameters"
}
```

### 3.4 Создание структуры каталогов

Структура каталогов преобразуется в JSON формат и помещается в узел "distrib_structure", содержащий дерево каталогов и файлов в соответствии с входными параметрами jsoner.py.
Дерево начинается с короткого имени каталога из параметра `-p`. Каждый файл отображается в виде узла (node) с именем файла, значением является строка `"FILE"`.  
Для описания структуры каталогов и файлов в формате JSON необходимо выполнить:  
`./jsoner.py -p examples/test-2/`  
или  
`python jsoner.py -p examples/test-2/`.

Для каталога test-2, имеющего структуру:

```
# tree examples/test-2/
examples/test-2/
├── configmaps
│   └── devops_test_fp.istio.all.conf.yaml
├── deploymentConfigs
│   ├── devops-test-fp-service
│   │   ├── configmaps
│   │   │   ├── devops_test_fp_2.conf.yaml
│   │   │   └── devops_test_fp.conf.yaml
│   │   └── properties
│   │       ├── devops_test_fp_2.conf
│   │       ├── devops_test_fp.conf
│   │       └── devops_test_fp.istio.all.conf
│   ├── devops-test-fp-service-2
│   │   └── properties
│   │       └── devops_test_fp_2.conf
│   └── istio
│       ├── config
│       │   ├── egress
│       │   │   ├── dsr-egress-mtls-iag.yaml
│       │   │   ├── dsr-egress-mtls-sgw-cache.yaml.invalid
│       │   │   ├── ef.yaml
│       │   │   ├── egress-gw.yaml
│       │   │   ├── egress-vs.yaml
│       │   │   ├── se-egress-mtls-nginx-gw.yaml
│       │   │   └── se-egress-tcp-general.yaml
│       │   └── ingress
│       │       ├── dsr-ingress.yaml
│       │       ├── ef.yaml
│       │       ├── gw-ingress-http.yaml
│       │       ├── gw-ingress-mtls.yaml
│       │       ├── istio-cm.yaml
│       │       └── vs-ingress-nginx-devops_test_fp.yaml
│       └── deployments
│           ├── egress
│           │   ├── dc-egress-mtls.yaml
│           │   └── svc-egress-mtls.yaml
│           └── ingress
│               ├── dc-ingress-mtls.yaml
│               ├── route-ingress-http.yaml
│               ├── route-ingress-mtls.yaml
│               └── svc-ingress.yaml
├── properties
│   └── devops_test_fp.istio.all.conf
├── test2yml.yaml
└── test_raw_text.txt

15 directories, 29 files

```

Результат будет выглядеть следующим образом:

```json
  "distrib_structure": {
    "test-2": {
      "test_raw_text.txt": "FILE",
      "configmaps": {
        "devops_test_fp.istio.all.conf.yaml": "FILE"
      },
      "properties": {
        "devops_test_fp.istio.all.conf": "FILE"
      },
      "test2yml.yaml": "FILE",
      "deploymentConfigs": {
        "devops-test-fp-service": {
          "configmaps": {
            "devops_test_fp_2.conf.yaml": "FILE",
            "devops_test_fp.conf.yaml": "FILE"
          },
          "properties": {
            "devops_test_fp.istio.all.conf": "FILE",
            "devops_test_fp_2.conf": "FILE",
            "devops_test_fp.conf": "FILE"
          }
        },
        "devops-test-fp-service-2": {
          "properties": {
            "devops_test_fp_2.conf": "FILE"
          }
        },
        "istio": {
          "config": {
            "ingress": {
              "gw-ingress-mtls.yaml": "FILE",
              "vs-ingress-nginx-devops_test_fp.yaml": "FILE",
              "istio-cm.yaml": "FILE",
              "gw-ingress-http.yaml": "FILE",
              "ef.yaml": "FILE",
              "dsr-ingress.yaml": "FILE"
            },
            "egress": {
              "egress-gw.yaml": "FILE",
              "se-egress-tcp-general.yaml": "FILE",
              "egress-vs.yaml": "FILE",
              "ef.yaml": "FILE",
              "se-egress-mtls-nginx-gw.yaml": "FILE",
              "dsr-egress-mtls-sgw-cache.yaml.invalid": "FILE",
              "dsr-egress-mtls-iag.yaml": "FILE"
            }
          },
          "deployments": {
            "ingress": {
              "dc-ingress-mtls.yaml": "FILE",
              "route-ingress-http.yaml": "FILE",
              "svc-ingress.yaml": "FILE",
              "route-ingress-mtls.yaml": "FILE"
            },
            "egress": {
              "svc-egress-mtls.yaml": "FILE",
              "dc-egress-mtls.yaml": "FILE"
            }
          }
        }
      }
    }
  },
```

Для записи полученного JSON в файл необходимо использовать параметр `-o`:
`python jsoner.py -p examples/test-2/ -o test.json`.

#### 3.4.1 Создание структуры каталогов и файлов (с масками)

Для описания структуры каталогов и файлов, отфильтрованных по маскам, необходимо выполнить:   
`./jsoner.py -p examples/test-2/ -im *devops_test_fp.istio.all.conf.yaml -o test.json`.

Результат:
```
INFO: Применены маски для поиска: ['*devops_test_fp.istio.all.conf.yaml']
{
  "examples/test-2/configmaps/devops_test_fp.istio.all.conf.yaml": {
    "raw": "kind: ConfigMap\napiVersion: v1\ndata:\n  devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.memory: 600Mi\n  devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.cpu: 350m\n  devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.maxEjectionPercent: '10'\n  devops-test-fp.ose.istio.ingress.deployment.spec.strategy.rollingUpdate.maxUnavailable: 100%\n  devops-test-fp.ose.istio.envoy-image: registry.redhat.io/openshift-service-mesh/proxyv2-rhel8@sha256:<...>\n  devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.cpu: 100m\n  devops-test-fp.ose.istio.ingress.route.spec.host.https.appFQDN: <...>\n  devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.cpu: 200m\n  devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.consecutive5xxErrors: '5'\n  devops-test-fp.ose.istio.egress.se.tcp.db.number: '1521'\n  devops-test-fp.ose.istio.egress.common.internal-port: '7070'\n  devops-test-fp.ose.istio.ingress.route.spec.host.http.appFQDN: <...>\n  devops-test-fp.ose.istio.ingress.deployment.spec.strategy.rollingUpdate.maxSurge: 0%\n  devops-test-fp.ose.istio.egress.deployment.spec.strategy.rollingUpdate.maxSurge: 0%\n  devops-test-fp.ose.istio.ingress.deployment.spec.replicas: '1'\n  devops-test-fp.ose.istio.egress.se.tcp.kafka.number: '9092'\n  devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.baseEjectionTime: 30s\n  devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.memory: 256Mi\n  devops-test-fp.ose.istio.ingress.envoy_filter.regex_match.client.cn: .CN=efsfhiagift-client.|.CN=00ca0001cefssoapift.\n  devops-test-fp.ose.istio.control-plane-istiod-service: istiod-basic-install\n  devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.memory: 800Mi\n  devops-test-fp.ose.istio.egress.deployment.spec.strategy.rollingUpdate.maxUnavailable: 100%\n  devops-test-fp.ose.istio.egress.deployment.spec.replicas: '1'\n  devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.interval: 10s\n  devops-test-fp.ose.istio.control-plane-project: efs-std-cdjedev-sbmg-control-panel\n  devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.memory: 512Mi\n  devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.cpu: 450m\nmetadata:\n  name: devops.test.fp.istio.all.conf.ver201\n  labels:\n    distribReleaseVersion: ver201\n    standardReleaseVersion: unknown\n",
    "structure": {
      "kind": "ConfigMap",
      "data": {
        "devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.memory": "512Mi",
        "devops-test-fp.ose.istio.egress.deployment.spec.replicas": "1",
        "devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.maxEjectionPercent": "10",
        "devops-test-fp.ose.istio.envoy-image": "registry.redhat.io/openshift-service-mesh/proxyv2-rhel8@sha256:<...>",
        "devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.cpu": "200m",
        "devops-test-fp.ose.istio.ingress.envoy_filter.regex_match.client.cn": ".CN=efsfhiagift-client.|.CN=00ca0001cefssoapift.",
        "devops-test-fp.ose.istio.egress.deployment.spec.strategy.rollingUpdate.maxSurge": "0%",
        "devops-test-fp.ose.istio.egress.se.tcp.kafka.number": "9092",
        "devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.cpu": "350m",
        "devops-test-fp.ose.istio.ingress.deployment.spec.strategy.rollingUpdate.maxUnavailable": "100%",
        "devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.memory": "800Mi",
        "devops-test-fp.ose.istio.control-plane-istiod-service": "istiod-basic-install",
        "devops-test-fp.ose.istio.control-plane-project": "efs-std-cdjedev-sbmg-control-panel",
        "devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.consecutive5xxErrors": "5",
        "devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.interval": "10s",
        "devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.cpu": "450m",
        "devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.memory": "600Mi",
        "devops-test-fp.ose.istio.egress.deployment.spec.strategy.rollingUpdate.maxUnavailable": "100%",
        "devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.memory": "256Mi",
        "devops-test-fp.ose.istio.egress.se.tcp.db.number": "1521",
        "devops-test-fp.ose.istio.egress.common.internal-port": "7070",
        "devops-test-fp.ose.istio.ingress.route.spec.host.https.appFQDN": "<...>",
        "devops-test-fp.ose.istio.ingress.deployment.spec.strategy.rollingUpdate.maxSurge": "0%",
        "devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.baseEjectionTime": "30s",
        "devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.cpu": "100m",
        "devops-test-fp.ose.istio.ingress.route.spec.host.http.appFQDN": "<...>",
        "devops-test-fp.ose.istio.ingress.deployment.spec.replicas": "1"
      },
      "apiVersion": "v1",
      "metadata": {
        "labels": {
          "standardReleaseVersion": "unknown",
          "distribReleaseVersion": "ver201"
        },
        "name": "devops.test.fp.istio.all.conf.ver201"
      }
    }
  },
  "distrib_structure": {
    "test-2": {
      "test_raw_text.txt": "FILE",
      "configmaps": {
        "devops_test_fp.istio.all.conf.yaml": "FILE"
      },
      "properties": {
        "devops_test_fp.istio.all.conf": "FILE"
      },
      "test2yml.yaml": "FILE",
      "deploymentConfigs": {
        "devops-test-fp-service": {
          "configmaps": {
            "devops_test_fp_2.conf.yaml": "FILE",
            "devops_test_fp.conf.yaml": "FILE"
          },
          "properties": {
            "devops_test_fp.istio.all.conf": "FILE",
            "devops_test_fp_2.conf": "FILE",
            "devops_test_fp.conf": "FILE"
          }
        },
        "devops-test-fp-service-2": {
          "properties": {
            "devops_test_fp_2.conf": "FILE"
          }
        },
        "istio": {
          "config": {
            "ingress": {
              "gw-ingress-mtls.yaml": "FILE",
              "vs-ingress-nginx-devops_test_fp.yaml": "FILE",
              "istio-cm.yaml": "FILE",
              "gw-ingress-http.yaml": "FILE",
              "ef.yaml": "FILE",
              "dsr-ingress.yaml": "FILE"
            },
            "egress": {
              "egress-gw.yaml": "FILE",
              "se-egress-tcp-general.yaml": "FILE",
              "egress-vs.yaml": "FILE",
              "ef.yaml": "FILE",
              "se-egress-mtls-nginx-gw.yaml": "FILE",
              "dsr-egress-mtls-sgw-cache.yaml.invalid": "FILE",
              "dsr-egress-mtls-iag.yaml": "FILE"
            }
          },
          "deployments": {
            "ingress": {
              "dc-ingress-mtls.yaml": "FILE",
              "route-ingress-http.yaml": "FILE",
              "svc-ingress.yaml": "FILE",
              "route-ingress-mtls.yaml": "FILE"
            },
            "egress": {
              "svc-egress-mtls.yaml": "FILE",
              "dc-egress-mtls.yaml": "FILE"
            }
          }
        }
      }
    }
  }
}
INFO: Всего файлов: 29, пропущено файлов: 28, обработано файлов: 1, из них с ошибками: 0
INFO: Обработано файлов: {'yaml': 1}
```

Примечание: структура каталогов строится всегда.

### 3.5 Создание структуры файлов

#### 3.5.1 Структура JSON-объекта

Имя узла (node) первого уровня содержит полное имя файла, включая путь к файлу от параметра `-d`.
Узел (node) первого уровня имеет два стандартных узла (node):
- **raw** — содержимое файла в текстовом виде. Позволяет применять правила с поиском по всему тексту.
- **structure** — структура файла, приведенная в JSON формат, см. [поддерживаемые форматы](#31-поддерживаемые-форматы). В случае ошибок преобразования узел (node) не создается.

Для формирования JSON из файлов каталога test-2, необходимо выполнить команду `python3 jsoner.py -p examples/test-2`:

```
   {
      "files": {
         "examples/test-2/configmaps/devops_test_fp.istio.all.conf.yaml": {
            "kind": "ConfigMap",
             "apiVersion": "v1",
             "data": {
                "devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.memory": "600Mi",
                "devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.requests.cpu": "350m",
                "devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.maxEjectionPercent": "10",
                "devops-test-fp.ose.istio.ingress.deployment.spec.strategy.rollingUpdate.maxUnavailable": "100%",
                "devops-test-fp.ose.istio.envoy-image": "registry.redhat.io/openshift-service-mesh/proxyv2-rhel8@sha256:<...>",
                "devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.cpu": "100m",
                "devops-test-fp.ose.istio.ingress.route.spec.host.https.appFQDN": "<...>",
                "devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.cpu": "200m",
                "devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.consecutive5xxErrors": "5",
                "devops-test-fp.ose.istio.egress.se.tcp.db.number": "1521",
                "devops-test-fp.ose.istio.egress.common.internal-port": "7070",
                "devops-test-fp.ose.istio.ingress.route.spec.host.http.appFQDN": "<...>",
                "devops-test-fp.ose.istio.ingress.deployment.spec.strategy.rollingUpdate.maxSurge": "0%",
                "devops-test-fp.ose.istio.egress.deployment.spec.strategy.rollingUpdate.maxSurge": "0%",
                "devops-test-fp.ose.istio.ingress.deployment.spec.replicas": "1",
                "devops-test-fp.ose.istio.egress.se.tcp.kafka.number": "9092",
                "devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.baseEjectionTime": "30s",
                "devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.requests.memory": "256Mi",
                "devops-test-fp.ose.istio.ingress.envoy_filter.regex_match.client.cn": ".CN=efsfhiagift-client.|.CN=00ca0001cefssoapift.",
                "devops-test-fp.ose.istio.control-plane-istiod-service": "istiod-basic-install",
                "devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.memory": "800Mi",
                "devops-test-fp.ose.istio.egress.deployment.spec.strategy.rollingUpdate.maxUnavailable": "100%",
                "devops-test-fp.ose.istio.egress.deployment.spec.replicas": "1",
                "devops-test-fp.ose.istio.ingress.dsr.spec.trafficPolicy.outlierDetection.interval": "10s",
                "devops-test-fp.ose.istio.control-plane-project": "<...>",
                "devops-test-fp.ose.istio.egress.deployment.spec.template.spec.containers.resources.limits.memory": "512Mi",
                "devops-test-fp.ose.istio.ingress.deployment.spec.template.spec.containers.resources.limits.cpu": "450m"
             },
             "metadata": {
                "name": "devops.test.fp.istio.all.conf.ver201",
                "labels": {
                   "distribReleaseVersion": "ver201",
                   "standardReleaseVersion": "unknown"
                }
             }
         },
         "examples/test-2/deploymentConfigs/istio/config/egress/se-egress-tcp-general.yaml": {
            "apiVersion": "networking.istio.io/v1alpha3",
            "kind": "ServiceEntry",
            "metadata": {
               "name": "egress-se-tcp-general-devops-test-fp-ver201"
            },
            "spec": {
               "exportTo": [
                  "."
               ],
               "location": "MESH_EXTERNAL",
               "resolution": "DNS",
               "hosts": [
                  "ignored992074"
               ],
               "ports": [
                  {
                     "name": "db",
                     "number": 1521,
                     "protocol": "TCP"
                  },
                  {
                     "name": "kafka",
                     "number": 9092,
                     "protocol": "TCP"
                  }
               ]
            }
         },
         "examples/test-2/deploymentConfigs/istio/config/egress/egress-gw.yaml": {
            "apiVersion": "networking.istio.io/v1alpha3",
            "kind": "Gateway",
            "metadata": {
               "name": "istio-egressgateway"
            },
            "spec": {
               "selector": {
                  "istio": "egressgateway"
               },
               "servers": [
                  {
                     "port": {
                     "number": 80,
                     "name": "http",
                     "protocol": "HTTP"
                     },
                  "hosts": [
                     "edition.cnn.com"
                  ]
               }
            ]
         }
      },
   }
   # Вывести справку
   python jsoner.py --help
   # Вывести структуру проекта в stdout
   python jsoner.py -p examples/test-2/
```

## 4. Подготовка схем (правила валидации)

- Схемы должны быть написаны на языке cue-lang.
- В соответствии со структурой json объекта схемы могут применяться к структуре дистрибутива, в таком случае первым узлом (node) схемы должен быть узел "distrib_structure", далее узлы в соответствии с путем до файла, начиная от каталога, указанного в параметре `-p` к jsoner.py.  
- Схемы могут применяться к структуре файлов (см. [поддерживаемые форматы](#31-поддерживаемые-форматы)), в таком случае первым узлом (node) схемы должна быть маска имени файла или полный путь/имя (в кавычках), вторым должен быть узел "structure".  
- Схемы могут применяться к "сырому" тексту файлов, в таком случае первым узлом (node) схемы должна быть маска имени файла или полный путь/имя (в кавычках), вторым должен быть узел "raw".  
