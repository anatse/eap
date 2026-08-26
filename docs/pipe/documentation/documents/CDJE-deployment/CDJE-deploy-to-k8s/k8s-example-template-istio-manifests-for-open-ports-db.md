# Пример шаблонов генерации Istio-конфигураций для открытия портов к БД

При появлении ошибки `template error while templating string: expected token '=', got '.'`
необходимо обновить используемый шаблон согласно инструкции текущего раздела.
Новый шаблон поддерживает совместимость со всеми версиями Ansible.

Для возможности соединения приложения с БД необходимо обеспечить для этого открытие соответствующих портов на уровне конфигураций **Istio Egress**.  

> На полигоне может быть как один, так и несколько экземпляров БД с разными портами.

Шаблоны конфигураций **Istio Egress** располагаются в используемом дистрибутиве. Они должны быть шаблонизированы и параметризованы таким образом, чтобы под разные среды с разным количеством БД и портов приложение работало корректно (на уровне конфигураций egress под данную среду был бы корректно сгенерирован список портов БД).

## Шаблон получения портов для одной конкретной БД

> Получение портов конкретных параметров.

В случае необходимости получить порт из параметра `jdbc.log_postgres.url=jdbc:postgresql://t-pgufllog.ca.<host>:<port>,t-pgufllog-extra.ca.<host>:<port>/pgufllog?targetServerType=master&prepareThreshold=0`, тогда шаблон будет выглядеть следующим образом:

+ Шаблон `service entry` для **Istio Egress**:

Необходимый параметр указывается в `{% set db_url = jdbc.log_postgres.url %}` (дальнейших действий не требуется)

```yaml+jinja
{% set db_url = lookup('custom_vars', 'jdbc.log_postgres.url') %}
{% set db_ports = (db_url | regex_findall('jdbc:postgresql:\/\/[^\/](.*)\/') | join('') | regex_findall(':([0-9]*)') + db_url | regex_findall('jdbc:[^:]*:thin:@.[^:]*:([0-9][^:]*)') + db_url | regex_findall('PORT=([^)]*)')) %}
apiVersion: networking.istio.io/v1alpha3
kind: ServiceEntry
metadata:
  name: egressgateway-integration-routing-tcp-unver
spec:
  exportTo:
    - .
  hosts:
    - ignored
  location: MESH_EXTERNAL
  ports:
{% for db_port in db_ports %}
    - name: tcp-db-port-{{ db_port }}
      number: {{ db_port }}
      protocol: TCP
{% endfor %}
```

**На выходе получится:**

```yaml
apiVersion: networking.istio.io/v1alpha3
kind: ServiceEntry
metadata:
  name: egressgateway-integration-routing-tcp-unver
spec:
  exportTo:
    - .
  hosts:
    - ignored
  location: MESH_EXTERNAL
  ports:
    - name: tcp-db-port-5433
      number: 5433
      protocol: TCP
    - name: tcp-db-port-5434
      number: 5434
      protocol: TCP
```

## Шаблон получения портов всех БД полигона

Получение всех доступных портов из **global.jdbc.conf-файла** среды.

+ Шаблон `service entry` для **Istio Egress**:

```yaml+jinja
# Макрос для получения всех доступных портов (при необходимости может быть скорректирован)
# vars_search_regex — паттерны, по которым искать переменные
  # jdbc_ports_search_regex — паттерны, по которым получать порт из значений
  {%- macro getListOfDbPorts() -%}
  {% set vars_search_regex = ['jdbc\..*\..*$'] %}
  {% set jdbc_ports_search_regex = ['jdbc:[^:]*:thin:@.[^:]*:([0-9][^:]*)', 'PORT=([^)]*)', '(?<=:)(\d+)(?=,|/)'] %}
  {% set dict_with_string_of_vars = {'string_of_vars': ''} %}
  {% for regex in vars_search_regex %}
  {% if dict_with_string_of_vars.update({'string_of_vars': dict_with_string_of_vars.string_of_vars + ' ' + (vars | dict2items | selectattr('key', 'match', regex) | list | items2dict).values() | join(' ')}) %} {% endif%}
  {% endfor %}
  {% set dict_with_list_of_ports = {'list_of_ports': ''} %}
  {% for regex in jdbc_ports_search_regex %}
  {% if dict_with_list_of_ports.update({'list_of_ports': dict_with_list_of_ports.list_of_ports + '^^^' + (dict_with_string_of_vars.string_of_vars| regex_findall(regex) | list | unique() | select() | list | join('^^^')) }) %} {% endif %}
  {% endfor %}
  {{dict_with_list_of_ports.list_of_ports.split('^^^') | list | unique() | select() | list | join('^^^')}}
  {%- endmacro -%}


apiVersion: networking.istio.io/v1alpha3
kind: ServiceEntry
metadata:
  name: egressgateway-integration-routing-tcp-unver
spec:
  exportTo:
    - .
  hosts:
    - ignored
  location: MESH_EXTERNAL
  ports:
  {% for db_port in (getListOfDbPorts() | trim).split('^^^') %}
- name: tcp-db-port-{{ db_port }}
  number: {{ db_port }}
  protocol: TCP
  {% endfor %}
```

**На выходе получится:**

```yaml
apiVersion: networking.istio.io/v1alpha3
kind: ServiceEntry
metadata:
  name: egressgateway-integration-routing-tcp-unver
spec:
  exportTo:
    - .
  hosts:
    - ignored
  location: MESH_EXTERNAL
  ports:
    - name: tcp-db-port-1521
      number: 1521
      protocol: TCP
    - name: tcp-db-port-1500
      number: 1500
      protocol: TCP
    - name: tcp-db-port-5432
      number: 5432
      protocol: TCP
```

## Работа со списком и циклом

В случае необходимости следует указать список в .conf-файле и выполнить итерацию по нему с помощью:

+ **_file.conf:_**

    ```
    my_param_from_conf_file=host1,host2,host3,host4
    ```

+ **_file.manifest:_**

    ```yaml+jinja
    {% for host in lookup('custom_vars', 'my_param_from_conf_file').split(',') %}
    host_name: {{ host | trim }}
      {% endfor %}
    ```

## Шаблон для приложения журналирования по версионированию хостов Elasticsearch в зависимости от выбранного кластера установки

**Постановка шаблона:**

В дистрибутиве, в месте аналогичному репозиторию приложения в котором вручную задавались переменные: `test1.ci02707148-iift-efs1-ds-fl-mmvts-control-plane`, требуется прописать конструкцию, чтобы на этапе миграции определились необходимые переменные:

```yaml+jinja
{% for cluster in datacenters %}
elastic_hosts.$$$cluster$$$=default_value
{% endfor %}
```

После миграции, `default_value` следует заменить на требуемое значение вручную.

`connection.string` заменяется на:

```
ufs-logger.es.connection.string=${elastic_hosts.${global.multiClusters.currentCluster}}
```

**Результат:**

По итогам миграции в репозиторий приложения будет произведена миграция настроек:

```yaml
elastic_hosts.sk: default_value
elastic_hosts.k8s: default_value
```

> Значение`default_value` заменяется на нужные значения хостов администратором.

В результате во время развертывания в OpenShift параметр `ufs-logger.es.connection.string` примет значение `elastic_hosts.<<текущий кластер>>`.

## Шаблонизация ServiceEntry для раскрытия параметров Kafka

Для осуществления шаблонизации ServiceEntry необходимо:

1. В файле `common.git/_global.kafka.conf` записать `Kafka string` в определенном формате:
   
    ```yaml
    #Kafka string — [host:ip:port:protocol:internal-port:internal-protocol]
    global.ose.istio.egress.kafka.bootservers=kafka.domain:xxx.xxx.xxx.xxx:9092:TLS:9097:TCP;kafka.domain:yyy.yyy.yyy.yyy:9092:TLS:9098:TCP
    ```

2. В репозитории приложения на записанную на первом шаге _строку_ требуется сослаться следующим образом:

    ```yaml
    ufsparams_config.ose.istio.egress.kafka.bootservers={{lookup('custom_vars','global.ose.istio.egress.kafka.bootservers')}}
    ```

3. Вместо четырех SE сделать **_kafka.yaml_**:

    ```yaml+jinja
    {% for custom_url in (lookup('custom_vars','ufsparams_config.ose.istio.egress.kafka.bootservers')).split(';') %}
            {% set custom_url_list = custom_url.split(':') %}
            {% set kafka_host = custom_url_list[0] %}
            {% set ip = custom_url_list[1] %}
            {% set port = custom_url_list[2] %}
            {% set protocol = custom_url_list[3] %}
            {% set internal_port = custom_url_list[4] %}
            {% set internal_protocol = custom_url_list[5] %}
    ---
    apiVersion: networking.istio.io/v1alpha3
    kind: ServiceEntry
    metadata:
      name: kafka-se-{{loop.index}}-${distrib.release.version}
    spec:
      addresses:
        - {{ ip }}
      exportTo:
        - .
      hosts:
        - {{ kafka_host }}
      location: MESH_EXTERNAL
      ports:
        - name: tcp-{{ port }}
          number: {{ port }}
          protocol: {{ protocol }}
      resolution: DNS
    {% endfor %}
    ```

Таким образом пайплайн в процессе запуска осуществит разрешение всех переменных и разделит получившийся файл по `'---'`, после чего завершит их развертывание по имени **metadata.name**.
