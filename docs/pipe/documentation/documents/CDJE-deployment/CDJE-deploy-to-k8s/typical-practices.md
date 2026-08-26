# Типовые практики и рекомендации

## Добавление пользовательских меток в манифесты

При использовании гибких плейбуков для развертывания в Kubernetes/OpenShift поддерживается возможность добавления
пользовательских меток (`labels`) в манифесты.

Данная возможность достигается с помощью использования шаблонизации и указания дополнительных аргументов в описании
гибкого плейбука в параметре `customArgs`.

:::{important}
При совпадении ключей приоритет сохраняется за исходными метками в манифесте.
:::

### Порядок действий

1. Создайте список меток, которые будут передаваться в манифесты.

   Список можно разместить в следующих файлах:

   + **environment.json**:
   
      ```json
      {
        "segment": {
          "labels": {
            "custom-label": "label",
            "custom-label-with-template": "{{ release.version }}"
          }
        }
      }
      ```
   
   + **subsystems.json**:
   
      + общий список меток для всех приложений:
      
      ```json
      {
        "__default": {
          "labels": {
            "custom-label": "label",
            "custom-label-with-template": "{{ release.version }}"
          }
        }
      }
      ```
      
      + список меток для конкретного приложения:
      
      ```json
      {
        "__default": {},
        "EXAMPLE_FP": {
          "labels": {
            "custom-label": "label",
            "custom-label-with-template": "{{ release.version }}"
          }
        }
      }
      ```
   
   + **environment.json** c использованием `includes`:
   
      Создайте файл с метками, например, `includes/labels.yaml`:
      
      ```yaml 
      custom-label: "label"
      custom-label-with-template: "{{ release.version }}"
      ```
      
      Укажите ссылку на него в `environment.json`:
      
      ```json
      {
        "segment": {
          "labels": "@@include=includes/labels.yaml"
        }
      }
      ```

2. В описании гибкого плейбука в параметре `customArgs` укажите шаблон, который подставит метки из пункта 1 в
   аргументы запуска скрипта. Подробнее см. в разделе ["Установка при помощи утилиты kubectl"](R1.3-kubectl-deploy.md).


   Пример шаблона в параметре `customArgs`:
   
   ```json
   {
     "customArgs": "{% set labels_json=(labels | to_json | tojson)[1:-1]| replace(': ',':') | replace(', ',',') %}--add-meta-labels-json={{ labels_json }} --add-template-labels-json={{ labels_json }}"
   }
   ```
   
   Описание элементов шаблона:

   | Элемент шаблона                                                                                      | Описание                                                                       |
   | ---------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------ |
   | `--add-meta-labels-json=`                                                                            | Аргумент, принимающий JSON-строку, которая дополняет метки в `metadata.labels` (при наличии конфликтующих ключей приоритет отдается меткам из исходного манифеста) |
   | `--add-template-labels-json=`                                                                        | Аргумент, принимающий JSON-строку, которая дополняет метки в `spec.template.metadata.labels` объектов (при наличии `spec.template` в объекте; при наличии конфликтующих ключей приоритет отдается меткам из исходного манифеста) |
   | `{{ labels_json }}`                                                                                  | JSON-строка с метками, которая будет подставлена в аргументы                   |
   | `{% set labels_json=(labels \| to_json \| tojson)[1:-1]\| replace(': ',':') \| replace(', ',',') %}` | Шаблон Jinja, который преобразует список меток, созданных в п.1, в JSON-строку |

### Примеры ссылок на переменную с метками в `customArgs`

:::{important}
В зависимости от расположения меток, ссылка на переменную в шаблоне может отличаться. Подробнее см. в
разделе ["Использование инструментов шаблонизации для конфигурационных файлов"](./k8s_templatizing-manifests.md).
:::

Ниже приведены типичные случаи:

#### 1. Список меток определен в `environment.json` в переменнной `labels`

   ```json
{
  "customArgs": "{% set labels_json=(labels | to_json | tojson)[1:-1]| replace(': ',':') | replace(', ',',') %}--add-meta-labels-json={{ labels_json }} --add-template-labels-json={{ labels_json }}"
}
   ```

#### 2. Список меток определен в `subsystems.json` в переменнной `labels`

```json
{
  "customArgs": "{% set labels_json=(fpConfig.labels | to_json | tojson)[1:-1]| replace(': ',':') | replace(', ',',') %}--add-meta-labels-json={{ labels_json }} --add-template-labels-json={{ labels_json }}"
}
   ```

#### 3. Метки передаются напрямую в параметре `customArgs`

   ```json
{
  "customArgs": "--add-meta-labels-json={\"custom-label\":\"label\",\"custom-label-with-template\":\"{{ release.version }}\"} --add-template-labels-json={\"harcode-label\":\"hardkod\",\"test\":\"test-for-test\"}"
}
   ```

#### Пример полной конфигурации плейбука

```json
{
  "segment": {
    "playbooks_flexible": [
      {
        "name": "OPENSHIFT_DEPLOY",
        "description": "Установка в OpenShift",
        "script": "runOSEKubectlDeploy.groovy",
        "resources": {
          "include": [
            "package/conf/**/*.yaml",
            "package/conf/**/files/*.*"
          ],
          "exclude": [
            "**/istio/**"
          ]
        },
        "args": {
          "addLabels": false,
          "customArgs": "{% set labels_json=(labels | to_json | tojson)[1:-1]| replace(': ',':') | replace(', ',',') %}--add-meta-labels-json={{ labels_json }} --add-template-labels-json={{ labels_json }}"
        }
      }
    ]
  }
}
```

## Установка минорных или мажорных релизов сервисов

Для обновления своего сервиса в Kubernetes/OpenShift возможен один из подходов:

1) Обновление сервиса поверх текущей версии. Для этого в каждом новом дистрибутиве с новой версией сервиса имена
   манифестов не должны меняться относительно предыдущей версии дистрибутива. Например, данный подход применяется при
   минорном обновлении сервиса.
2) Установка новой версии сервиса рядом. Для этого имена манифестов новой версии должны быть отличными от предыдущей
   версии сервиса (например, иметь в имени параметр с номером релиза сервиса). Например, данный подход применяется при
   мажорном обновлении сервиса, когда мажорный релиз ставится рядом для возможности работоспособности, как старого API
   сервиса, так и не обратносовместимого нового.

## Рекомендации по составлению шаблонов для конфигураций Kubernetes/OpenShift

### ServiceEntry

```yaml+jinja
{%- set hosts = [
  lookup('custom_vars','global.default.nlb_mm.host'),
  lookup('custom_vars','global.default.nlb_ii.host'),
  lookup('custom_vars','global.default.nlb_bh.host'),
  lookup('custom_vars','host_se_must_be_moved'),
  lookup('custom_vars','second_host_se_must_be_moved'),
  lookup('custom_vars','host_se_copy'),
  lookup('custom_vars','host_must_be_delete')
] -%}
  {%- set unique_hosts = hosts |unique -%}
  {%- set result_host = [ ] -%}
  {%- set result_addresses = [ ] -%}
  {%- for host in unique_hosts -%}
  {%- if host is defined and host|length > 0 -%}
  {%- if (host |regex_search("^(([ 0-9 ]|[1-9][0-9]|1[0-9]{2}|2[0-4][0-9]|25[0-5])\.){3}([0-9]|[1-9][0-9]|1[0-9]{2}|2[0-4][0-9]|25[0-5])(:?\\[0-3]([0-9])?)?$")) -%}
         {{ result_addresses.append(host) }}
         {%- else -%}
         {{ result_host.append(host) }}
         {%- endif -%}
         {%- endif -%}
         {%- endfor +%}
     apiVersion: networking.istio.io/v1alpha3
     kind: ServiceEntry
     metadata:
       name: egressgateway-devops-test-fp-mtls-nginx-gw-{{lookup('custom_vars','distrib.release.version') }}
spec:
  exportTo:
    - .
  hosts:
  {%- for host_var in result_host +%}
  - {{ host_var }}
  {%- endfor +%}
  addresses:
  {%- for address_var in result_addresses +%}
  - {{ address_var }}
  {%- endfor +%}
  location: MESH_EXTERNAL
  {%- set unique_ports = [ ] %}
  {% set http_ports = [
    lookup('custom_vars','global.default.nlb_mm.port.R18.3'),
    lookup('custom_vars','global.default.nlb_mm.port.R18.5'),
    lookup('custom_vars','global.default.nlb_mm.port.R19.4'),
    lookup('custom_vars','global.default.nlb_mm.port.R19.5'),
    lookup('custom_vars','global.default.nlb_mm.port.R20.1'),
    lookup('custom_vars','global.default.nlb_bh.port.R18.3'),
    lookup('custom_vars','global.default.nlb_bh.port.R18.3')
  ] | unique -%}
    {% set https_ports = [
      lookup('custom_vars','global.default.nlb_mm.port.R18.3'),
      lookup('custom_vars','global.default.nlb_mm.port.R18.5'),
      lookup('custom_vars','global.default.nlb_mm.port.R19.4'),
      lookup('custom_vars','global.default.nlb_mm.port.R19.5'),
      lookup('custom_vars','global.default.nlb_mm.port.R20.1'),
      lookup('custom_vars','global.default.nlb_bh.port.R18.3'),
      lookup('custom_vars','global.default.nlb_bh.port.R18.3')
    ] | unique -%}
      ports:
      {%- for port in http_ports +%}
      {%- if port is defined and port|length > 0 and port not in unique_ports -%}
      {{ unique_ports.append(port) }}
      - name: http{{loop.index}}                            
        number: {{ port }}
        protocol: HTTP
      {%- endif -%}
      {%- endfor +%}
      {%- for port in https_ports +%}
      {%- if port is defined and port|length > 0 and port not in unique_ports -%}
      {{ unique_ports.append(port) }}
      - name: https{{loop.index}}
        number: {{ port }}
        protocol: HTTPS
      {%- endif -%}
      {%- endfor +%}
    resolution: DNS
```

### VirtualService

```yaml+jinja
{% set hosts_vars = [
  lookup('custom_vars','host_must_be_exist'),
  lookup('custom_vars','host_must_be_delete'),
  lookup('custom_vars','host_dont_exist')
] -%}
  {% set result_host = [ ] -%}
  {% for host_var in hosts_vars -%}
  {% if host_var is defined and host_var|length > 0 %}
  {{ result_host.append(host_var) }}
  {% endif %}
  {%- endfor %}
apiVersion: networking.istio.io/v1alpha3
kind: VirtualService
metadata:
  name: direct-cnn-through-egress-gateway
spec:
  hosts:
  {% for host in result_host -%}
  - {{host}}
  {% endfor -%}
  gateways:
    - istio-egressgateway
    - mesh
  http:
    - match:
        - gateways:
            - mesh
          port: 80
      route:
        - destination:
            host: istio-egressgateway.istio-system.svc.cluster.local
            subset: cnn
            port:
              number: 80
          weight: 100
    - match:
        - gateways:
            - istio-egressgateway
          port: 80
      route:
        - destination:
            host: edition.cnn.com
            port:
              number: 80
          weight: 100

```

### DestinationRule

```yaml+jinja
{% if lookup('custom_vars', 'global.platform.sgw.route.cache.host', default='') != '' and lookup('custom_vars', 'global.platform.sgw.cache.port', default='') != '' %}
apiVersion: networking.istio.io/v1alpha3
kind: DestinationRule
metadata:
  name: egress-dsr-mtls-sgw-cache-devops-test-fp-{{lookup('custom_vars','distrib.release.version')}}
spec:
  exportTo:
    - .
  host: {{lookup('custom_vars','global.platform.sgw.route.cache.host')}}                             # Внешний хост Nginx;
  trafficPolicy:
    loadBalancer:
      simple: ROUND_ROBIN
    portLevelSettings:
      - port:
          number: {{lookup('custom_vars','global.platform.sgw.cache.port')}}                                                          # Порт внешнего Nginx;
        tls: # Сертификаты среды, которыми шифруется трафик, развернутые средствами пайплайна;
          caCertificates: /etc/istio/egressgateway-ca-certs/root.crt
          clientCertificate: /etc/istio/egressgateway-certs/tls.crt
          mode: MUTUAL
          privateKey: /etc/istio/egressgateway-certs/tls.key
  {% endif %}
```

### ConfigMap

```yaml+jinja
apiVersion: "v1"
kind: "ConfigMap"
metadata:
  name: "<имя ConfigMap>"
data:
  {% set conf_keys = query('keys_from_conf', configFp.currentName + '/conf/config/parameters/<имя conf файла>') %}
    {% for key in conf_keys %}
    {{ key }}: '{% if lookup('vars', key) in [true,false,"true","false"] %}{{ lookup('vars', key) | string | lower }}{% else %}{{ lookup('vars', key) }}{% endif %}'
    {% endfor %}
```
