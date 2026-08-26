# Создание топиков для Kafka: KAFKA_UPDATE_FP 

Опция развертывания **KAFKA_UPDATE_FP** позволяет создавать топики в кластере Kafka.

## Подготовка конфигураций для создания топиков в Kafka

Для создания топиков в Kafka с помощью продукта Platform V DevOps Tools (DOT) необходимо:

1. Выполнить настройки в файле **_kafka_fp.<fp_name>.json_**
2. Выполнить настройки в файле **_kafka_fp.<fp_name>.conf_**
3. Разместить в директории `/conf/config/definitions` файлы **_kafka_fp.<fp_name>.json_** и **_kafka_fp.<fp_name>.conf_**

### Настройки в файле kafka_fp.<fp_name>.json

В файле _kafka_fp.<fp_name>.json_ все значения прописываются в виде ссылок на параметры из файла 
**_kafka_fp.<fp_name>.conf_**.

Пример заполнения **_kafka_fp.<fp_name>.json:_**

```json
{
    "create_point_to_point_objects": "${create_point_to_point_objects}",
    "point_to_point": {
          "fp_ID": "${fp_ID}",
          "partitions": "${point_to_point.partitions}",
          "replication_factor": "${point_to_point.replication_factor}",
           "retention_ms": "${point_to_point.retention_ms}",
 
           "retention_bytes": "${point_to_point.retention_bytes}",
           "max_message_bytes": "${point_to_point.max_message_bytes}"
    },
    "create_pubsub_objects": "${create_pubsub_objects}",
    "pubsub": {
          "partitions": "${pubsub.partitions}",
          "replication_factor": "${pubsub.replication_factor}",
          "retention_ms": "${pubsub.retention_ms}",
 
          "retention_bytes": "${pubsub.retention_bytes}",
          "max_message_bytes": "${pubsub.max_message_bytes}",
          "topics_list": [
               "${pubsub_1_name}",
               "${pubsub_2_name}"
          ]
     }
}
```

### Заполнение kafka_fp.<fp_name>.conf

Пример заполнения **_kafka_fp.<fp_name>.conf:_**

```yaml
# (on|off) Включает создание топиков point to point
create_point_to_point_objects=on

# (on|off) Включает создание топиков pubsub
create_pubsub_objects=on

# Имя приложения для целей параметризации имен топиков point to point
fp_ID=SERVICE_NAME

# Число партиций для топиков point to point
point_to_point.partitions=1

# Число реплик для топиков point to point
point_to_point.replication_factor=3

# Retention для топиков point to point
point_to_point.retention_ms=600000

# Max_message_bytes для топиков point to point
point_to_point.max_message_bytes=4544563

# Число партиций для топиков pubsub
pubsub.partitions=1

# Число реплик для топиков pubsub
pubsub.replication_factor=3

# Retention для топиков pubsub
pubsub.retention_ms=600000

# Max_message_bytes для топиков pubsub
pubsub.max_message_bytes=4544563


# Имя первого топика pubsub
pubsub_1_name={{ INNER_ZONE }}.SERVICE_NAME.SERVICE_VERSION

# Имя второго топика pubsub
pubsub_2_name={{ INNER_ZONE }}.SERVICE_NAME2.SERVICE_VERSION2
```

:::{note}
Указав все параметры, файлы _kafka_fp.<fp_name>.json_ и _kafka_fp.<fp_name>.conf_ необходимо 
разместить директории `/conf/config/definitions`  
:::

## Шаблонизация конфигурационного файла для создания топиков в Kafka 

### Ссылка на параметры и источники параметров

Шаблонизация манифестов выполняется с помощью `jinja2`.

:::{important}
1. Параметры вида `test.test2-test3`, содержащие знак "тире" **ВСЕГДА** необходимо
    оборачивать в `lookup('custom_vars','test.test2-test3')`, так
    как Ansible воспринимает знак "тире" как знак математического минуса. 
2. Большинство шаблонов можно отладить здесь – <https://ansible.sivel.net/test/>. Нужно помнить 
   только то, что `custom_vars` необходимо заменить на `vars`, поскольку онлайн-отладчик не поддерживает самописные конфигурации. 
3. На параметры из `.yaml` файлов следует ссылаться через `{{ param_from_yaml }}`, а
    на параметры из `.conf` файлов через `{{ lookup('custom_vars',
    'param_from_conf') }}` (см. таблицу ниже).
:::

#### Источники параметров и способы ссылок на них для файлов дистрибутива сервиса

| Что параметризируется  | Источник параметров (чем параметризируется) | Пример как ссылаться на параметры из указанного источника |
|---|---|---|
| <репозиторий настроек сервиса на среде>/ <br> &nbsp; ◦ `conf/config/parameters/_global.kafka.conf` <br><br> <дистрибутив сервиса>/ <br> &nbsp; ◦ `package/conf/distrib.yml` | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ `installer/system/efs/config/parameters/_global.kafka.conf` <br><br> <репозиторий настроек сервиса на среде>/ <br> &nbsp; ◦ `config/parameters/_global.kafka.conf` | Ссылка на значение: `{{ lookup('custom_vars','my.param.pampam') }}` <br> Вариант с hardcode значением по умолчанию: `{{ lookup('custom_vars','my.param.pampam',default='my-def-val') }}` <br> Вариант, когда значением по умолчанию выступает другая переменная: `{{ lookup('custom_vars','my.param.pampam',default=lookup('custom_vars','another.param')) }}` <br> Вариант смешанных значений по умолчанию: `lookup('custom_vars','my.param.pampam',default='startManager.' + lookup('custom_vars','another.param')+'.host') }}` |
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ `ansible/globalInventory` <br><br> <репозиторий настроек сервиса на среде>/ <br> &nbsp; ◦ `**/inventory` | Пример получения списка хостов группы: `{{ groups['some_group'] }}` <br><br> Получение переменной `ansible_host` из первого хоста группы `your_host_group`: `{{ hostvars['your_host_group'][0].ansible_host }}` <br><br> Получение всех IP адресов группы `*` |
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ _environment.json_ | `{{ configEnv.param }}` |
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ _subsystems.json_ | `{{ fpConfig.param }}` `**` |
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ `ansible/kafka/kafka_common.conf.yml` <br><br> <дистрибутив сервиса>/ <br> &nbsp; ◦ `package/conf/distrib.yml` | `{{ my.param.pampam }}`

`*`:
Получение всех IP адресов группы:

```yaml
"{{ groups['your_host_group'] | map('extract', hostvars, ['ansible_host']) | join(',') }}"
```

`**`:

:::{important}
При ссылке на поле `app_name` следует использовать конструкцию: `{{ fpConfig.  
app_name_dublicated }}`
:::

#### Источники параметров и способы ссылки на них для файлов средоспецифичных параметров в репозиториях среды

| Что параметризируется  | Источник параметров (чем параметризируется) | Пример как ссылаться на параметры из указанного источника |
|---|---|---|
| <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ `installer/system/efs/config/parameters/_global.kafka.conf` <br> &nbsp; ◦ `ansible/globalInventory`  <br> &nbsp; ◦ `ansible/kafka/kafka_common.conf.yml` <br> &nbsp; ◦ _environment.json_ <br> &nbsp; ◦ _subsystems.json_ | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ `installer/system/efs/config/parameters/_global.kafka.conf` | `{{ lookup('custom_vars','my.param.pampam') }}` |
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ `ansible/globalInventory` | Пример получения списка хостов группы: `{{ groups['some_group'] }}` <br><br> Получение переменной `ansible_host` из первого хоста группы `your_host_group`: `{{ hostvars['your_host_group'][0].ansible_host }}` |
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ _environment.json_ | `{{ lookup('custom_vars', configEnv.param) }}` | 
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ _subsystems.json_ | `{{ lookup('custom_vars', fpConfig.param) }}` | 
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ `ansible/kafka/kafka_common.conf.yml` | `{{ lookup('custom_vars',my.param.pampam) }}`

## Настройка конфигурационных файлов на среде для создания топиков в Kafka

Пререквизиты для корректной работы роли:

+ Созданный сервер/кластер Kafka.
+ Выполнена первичная настройка Deploy job, в том числе настроены
    необходимые для ее работы Jenkins **credentials** или интеграция с
    [hashicorp vault](../CDJE-hashicorp-integration/hashicorp-integration-setup.md).
+ Выполнена маграция дистрибутив **common**.
+ Используемые скрипты Ansible не ниже `release/D-01.
  001.0-450`
+ В Jenkins credentials должен быть добавлен сертификат `gatewayClientCer`, из-под данного сертификата будет работать Jenkins job в режиме mTLS
+ На кластере Kafka созданы правила ACL.

    **Правила ACL для кластера Kafka:**
    
    | Resource type | Resource name | Principal                       | Host | Operation | Permission type |
    |---------------|---------------|---------------------------------|------|-----------|-----------------|
    | TOPIC         | \*            | DN сертификата gatewayClientCer | \*   | READ      | ALLOW           
    | CLUSTER       | kafka-cluster | DN сертификата gatewayClientCer | \*   | ALTER     | ALLOW           
    | CLUSTER       | kafka-cluster | DN сертификата gatewayClientCer | \*   | CREATE    | ALLOW           
    | GROUP         | \*            | DN сертификата приложения-потребителя   | \*   | READ      | ALLOW
    | GROUP         | \*            | DN сертификата приложения-потребителя   | \*   | DESCRIBE  | ALLOW 

Для настройки конфигурационных файлов для создания топиков в Kafka
необходимо:

1. В **common** репозитории среды в файле **environment.json** настроить отображение опций 
    (чекбоксов) 
    в UI Jenkins Deploy job и настройки работы функциональности.
2. В **common.conf.yml** каждого блока заполняется хост, порт, имя и URL каждой БД.
3. В common-репозитории среды в файле в **\environment_vault.conf** заполнены
   средоспецифичные чувствительные параметры. Это те, на которые из
   дистрибутивов сервисов идут ссылки (т.е. список таких параметров к
   заполнению определяется командой, составляющей конфигурации развертывания
   в дистрибутиве сервиса. Такие параметры должны быть описаны в инструкции по
   установке этого дистрибутива), см. [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md).
4. Заполнить `inventory`
5. Заполнить `globalInventory`.
6. Указать дополнительную информацию, при разворачивании топиков с `mtls_mode=true`.

### Заполнение environment.json

Файл **_environment.json_** является основным конфигурационным файлом Deploy tools (CDJE) и
расположен в репозитории **common** каждой среды. Данный файл служит для включения/выключения
различных функциональных возможностей CDJE и настройки параметров.

Для создания топиков в Kafka необходимо используется следующий сценарий (playbook):

```json
"playbooks_fpi": {
  "KAFKA_UPDATE_FP": {
    "id": 9
  }
```

### Заполнение kafka_broker_config.conf.yml

```yaml
##########################[ MAIN ]#########################
# Идентификатор брокера.
broker.id: "1"
# Директория, в которой хранятся данные журнала. Дополнение к параметру log.dirs
log.dir: "data/kafka-data"

########################[ ZOOKEEPER ]######################
# Задает строку подключения ZooKeeper в форме имя хоста: порт, где хост и порт - это хост и порт сервера ZooKeeper.
zookeeper.connect: "host:2181"
# Максимальное время, в течение которого клиент ожидает установления соединения с ZooKeeper. Если не установлен, используется значение в zookeeper.session.timeout.ms
zookeeper.connection.timeout.ms: "30000"
# Тайм-аут сеанса Zookeeper.
zookeeper.session.timeout.ms: "30000"

  #####################[ AUTHENTICATION ]####################
  # Список URI, разделенных запятыми, которые REST API будет прослушивать. Поддерживаемые протоколы - HTTP и HTTPS.
  listeners: "SSL://10.121.******:9092"
  # Протокол безопасности, используемый для связи между брокерами. Допустимые значения: PLAINTEXT, SSL, SASL_PLAINTEXT, SASL_SSL
  #security.inter.broker.protocol: "SSL"

# Расположение файла хранилища ключей.
ssl.keystore.location: "ssl/kafka-server.jks"
# Расположение файла хранилища доверенных сертификатов.
ssl.truststore.location: "ssl/kafka-server.jks"
# Пароль хранилища для файла хранилища ключей.
ssl.keystore.password: ""
# Пароль для файла хранилища доверенных сертификатов.
ssl.truststore.password: ""
# Пароль закрытого ключа в файле хранилища ключей.
ssl.key.password: ""

# Настраивает брокер kafka для запроса аутентификации клиента.
# Если установлено значение required, требуется аутентификация клиента.
# Если установлено значение requested, аутентификация клиента не является обязательной. Если этот параметр установлен, клиент может не предоставлять аутентификационную информацию о себе.
# Если установлено значение none, аутентификация клиента не требуется.
ssl.client.auth: "required"
# Список протоколов, разрешенных для SSL-соединений.
ssl.enabled.protocols: "TLSv1.2"
# Алгоритм идентификации конечной точки для проверки имени хоста сервера с помощью сертификата сервера.
ssl.endpoint.identification.algorithm: ""

#####################[ AUTHORIZATION ]#####################
# Полное имя класса, реализующего интерфейс sorg.apache.kafka.server.authorizer.Authorizer, который используется брокером для авторизации.
authorizer.class.name: "kafka.security.auth.SimpleAclAuthorizer"
# Добавление суперпользователей в server.properties
super.users: "User:CN:,OU:00CA,O:Savings Bank of the Russian Federation,C:RU"
# ACL модификация.
allow.everyone.if.no.acl.found: "false"

###################[ ZK AUTHORIZATION ]####################
# Настроить клиент для использования безопасных списков контроля доступа.
zookeeper.set.acl: "false"

#########################[ TOPICS ]########################
# Включить автоматическое создание топиков на сервере.
auto.create.topics.enable: "false"
# Позволяет удалить топики. Удаление топиков через инструмент администратора не будет иметь никакого эффекта, если эта конфигурация отключена.
delete.topic.enable: "true"
# Количество разделов журнала по умолчанию для каждого топика.
num.partitions: "10"
# Фактор репликации для топиков consumer offset (Более высокое значение обеспечивает лучшую доступность). Топики не будут создаваться, до тех пор пока кластер не достигнет размера соответствующего фактору репликации.
offsets.topic.replication.factor: "3"
# Коэффициент репликации для топиков транзакции. Создание внутреннего топика завершится ошибкой, пока размер кластера не будет соответствовать этому требованию фактора репликации.
transaction.state.log.replication.factor: "3"
# Переопределение конфигурации min.insync.replicas для топиков транзакции.
transaction.state.log.min.isr: "3"
# Количество байтов сообщений, получаемых для каждого раздела.
replica.fetch.max.bytes: "5242880"

#######################[ CONSUMERS ]#######################
# Максимально допустимое время ожидания сеанса для зарегистрированных потребителей.
group.max.session.timeout.ms: "300000"

############# [ GROUP COORDINATOR SETTINGS ] ##############
# Время, в течение которого координатор группы будет ждать, пока больше потребителей присоединятся к новой группе, перед выполнением первой перебалансировки.
group.initial.rebalance.delay.ms: "3000"

#####################[ SOCKET SERVER ]#####################
# Буфер SO_SNDBUF сокетов сервера сокетов.
socket.send.buffer.bytes: "102400"
socket.receive.buffer.bytes: "102400"
# Максимальное количество байтов в запросе сокета.
socket.request.max.bytes: "104857600"
# Количество потоков, которые сервер использует для получения запросов из сети и отправки ответов в сеть.
num.network.threads: "3"
# Количество потоков, используемых сервером для обработки запросов, которые могут включать дисковый ввод-вывод.
num.io.threads: "8"
# Количество потоков сборщика, используемых для репликации сообщений от исходного брокера. Увеличение этого значения может увеличить степень параллелизма ввода-вывода в подчиненном брокере.
num.replica.fetchers: "2"
# Количество потоков на каталог данных, которые будут использоваться для восстановления журнала при запуске и очистки при завершении работы.
num.recovery.threads.per.data.dir: "1"

#########################[ LOGS ]##########################
# Количество часов для хранения файла журнала перед его удалением (в часах).
log.retention.hours: "3"
# Максимальный размер одного файла журнала.
log.segment.bytes: "1073741824"
# Частота в миллисекундах, с которой очиститель журналов проверяет, подходит ли какой-либо журнал для удаления.
log.retention.check.interval.ms: "300000"
# Включает процесс очистки журналов для запуска на сервере.
log.cleaner.enable: "true"
  # Количество сообщений, накопленных в разделе журнала до того, как сообщения будут сброшены на диск.
  log.flush.interval.messages: "10000"
  # Максимальное время в миллисекундах, в течение которого сообщение в любом топике хранится в памяти перед сбросом на диск.
  log.flush.interval.ms: "1000"
  # Максимальный размер журнала до его удаления.
  log.retention.bytes: "1073741824"

######################[ CONFLUENT ]########################
# Список классов для использования в качестве репортеров метрик.
metric.reporters: "io.confluent.metrics.reporter.ConfluentMetricsReporter"
# Серверы начальной загрузки для кластера Kafka, для которых будут публиковаться метрики.
confluent.metrics.reporter.bootstrap.servers: "localhost:9092"
# Количество реплик в топике метрик. Не должно быть больше, чем количество брокеров в кластере Kafka.
confluent.metrics.reporter.topic.replicas: "1"
# Включение функции метрик.
confluent.support.metrics.enable: "false"
# Идентификатор клиента для сбора дополнительной информации о брокере Kafka.
confluent.support.customer.id: "anonymous"
# Директория, в которой хранятся данные журнала. Если не установлено, используется log.dir
log.dirs: "/KAFKADATA"
# Контролирует, как долго Kafka будет помнить смещение в топике.
offsets.retention.minutes: "43200"
# Максимальное количество сеансов инкрементной выборки, которое будет поддерживаться.
max.incremental.fetch.session.cache.slots: "10000"
# Максимальное время до развертывания нового сегмента журнала (в часах). Вторично по отношению к свойству log.roll.ms
log.roll.hours: "1"
# Число запросов в очереди, разрешенных для плоскости данных до блокировки сетевых потоков.
queued.max.requests: "1000"
```

### Заполнение kafka_common.conf.yml

```yaml
# Инсталляционная директория
KAFKA_INSTALL_DIR: "/opt/Apache/kafka"
# Директория с конфигурацией
KAFKA_CONFIG_DIR: "/opt/Apache/kafka/etc/kafka"
# Директория, где хранятся резервные копии
KAFKA_BACKUP_CONFIG_DIR: "/home/kafka/backup_config"
# Пороговое время в течение которого происходит рестарт брокера после модификации
KAFKA_COUNT_VALUE: "30"
# Значение тайм-аута перед переходом брокера в режим active
KAFKA_TIMEOUT_VALUE: "10"
# Количество перепроверок при роллинг-рестарте, все-ли реплицированные разделы синхронизированы
RETRIES_ROLLING_VALUE: "5"
# Время ожидания между попытками в секундах
DELAY_ROLLING_VALUE: "5"
# Количество последних хранящихся резервных копий
BACKUP_ROTATION_NUMBER: "20"
# Режим восстановления. При true в случае сбоя, брокер автоматически восстановится из последней резервной копии
recovery_mode: "true"
# Режим работы при включенном mtls
mtls_mode: "true"
# Время в минутах клиентского ввода при опции восстановления
client_input_timeout: "10"
# Уникальное имя для сертификата в режиме MTLS
mtls_dn: ""
# Адреса подключения к текущему кластеру
entrypoint_broker_listener_security: "{{ UNIFIED_CLUSTER }}"
# Директория пользователя kafka для нужд temp-файлов
kafka_temp: "/home/kafka"
# Кластер мониторинга
MON_CLUSTER: "mon_host1:mon_port1, mon_host2:mon_port2, mon_host3:mon_port3"
# Кластер аудита
AUD_CLUSTER: "aud_host1:aud_port1, aud_host2:aud_port2, aud_host3:aud_port3"
# Кластер журналирования
LOGGER_CLUSTER: "logger_host1:logger_port1, logger_host2:logger_port2, logger_host3:logger_port3"
# Единый кластер
UNIFIED_CLUSTER: "unified_host1:unified_port1, unified_host2:unified_port2, unified_host3:unified_port3"
```

:::{note} 
Для корректной выдачи ACL на топики необходимо заполнить параметр `mtls_dn` из **common** 
среды (файл **_kafka_common.conf.yml_**). По умолчанию он идет пустой строкой, в которую следует 
вписать DN от клиентских сертификатов приложения.
:::

### Заполнение _passwords.conf

:::{attention}
Начиная с версии Platform V DevOps Tools (DOT) 1.7.3 файл _passwords.conf признан устаревшим. Вместо него используйте файл pipeline_vault.conf/environment_vault.conf см. [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md).
:::

Файл **__passwords.conf_** выступает в роли хранилища секретных параметров. Является
заменой или дополнением к файлу **_secret.yml_** и
хранится на стенде в формате `OpenSSL`, при этом шифруется с сервера/рабочей машины,
на котором установлен OpenSSL. На стенде для зашифровки и
расшифровки используется **Jenkins Secret Text**.

Для использования произвольного названия ID Credentials для расшифровки
**_passwords.yml_** необходимо также произвести дополнительную настройку файла
**_environment.json_** на используемом стенде. В частности, перенести блок
`"credentials"` в секцию среды и сменить значение у
ключа `"openshiftOpsPasswordsCred"`.

Например:
+ Было: `"openshiftOpsPasswordsCred": "oldCredId"`,
+ Стало: `"openshiftOpsPasswordsCred": "newCredId"`

```yaml
# Эти пароли перетрут пароли, определенные в _global.kafka.conf
  
encMarker=<secret_pass>
 
# Password
***_ADMIN=<name>
***_PASS=<password>
```

[Использование HashiCorp в роли хранилища секретных параметров помимо файла passwords.conf. Настройка интеграции с HashiCorp](../CDJE-hashicorp-integration/index.md). 

### Заполнение inventory

На стенде необходимо сослаться в `inventory` приложения группу Kafka на группу брокеров из 
`globalInventory`:

:::{warning}
При копировании все комментарии необходимо убрать.
:::

```yaml
[local]
localhost ansible_connection=local
 
[kafka:children]
unified_cluster #Группа с брокерами KAFKA из globalInventory
 
.....................
 
[hosts:children]
local
kafka
.....................
```

#### Создание кластеров Kafka

Начиная с релиза 1.7.4 продукта Platform V DevOps Tools (DOT) доступна опциональная возможность создавать объекты Kafka в разрезе кластеров, указав их в inventory приложения:

```yaml
kafka_cluster1:
  vars:
    zookeeper_port: ...
    listener_port: ...
    ...
    create_point_to_point_objects: "on"
    point_to_point: |
      {
        "fp_ID": "{{fp_ID}}",
        "partitions": "1",
        "replication_factor": "3",
        "retention_ms": "600000",
        "max_message_bytes": "4544563"
      }
    create_pubsub_objects: "on"
    pubsub: |
      {
        "partitions": "1",
        "replication_factor": "3",
        "retention_ms": "600000",
        "max_message_bytes": "4544563",
        "topics_list": [
          "SEGMENT_ID.SERVICE_NAME_1.cluster1_topic",
          "SEGMENT_ID.SERVICE_NAME_2.cluster1_topic"
        ]
      }
  
kafka_cluster2:
  vars:
    zookeeper_port: ...
    listener_port: ...
    ...
    create_point_to_point_objects: "on"
    point_to_point: |
      {
        "fp_ID": "{{fp_ID}}",
        "partitions": "1",
        "replication_factor": "3",
        "retention_ms": "600000",
        "max_message_bytes": "4544563"
      }
    create_pubsub_objects: "on"
    pubsub: |
      {
        "partitions": "1",
        "replication_factor": "3",
        "retention_ms": "600000",
        "max_message_bytes": "4544563",
        "topics_list": [
          "SEGMENT_ID.SERVICE_NAME_1.cluster2_topic",
          "SEGMENT_ID.SERVICE_NAME_2.cluster2_topic"
        ]
      }
  
kafka:
  children:
    kafka_cluster1:
    kafka_cluster2:
```

При этом в дистрибутиве приложения в файле distrib.yml требуется заполнить новую секцию `kafka_configs`, указав в ней список кластеров, которые необходимы для этого дистрибутива:
```yaml
...
kafka_configs:  
  kafka_cluster1: ''
  kafka_cluster2: ''
...
```

Также существует возможность шаблонизации объекта с помощью Jinja. Это позволяет гибко настраивать список кластеров Kafka, на которые требуется произвести развертывание конфигурации. Для использования шаблонизации необходимо использовать переменную, например `use_all`, она должна принимать значения `true`/`false`.
Данную переменную можно заполнять в `distrib.yml` или в `_global.kafka.conf`. Пример заполнения переменной `kafka_configs` при шаблонизации:
```yaml
use_all: true

cl_only2:
cluster2: ''

cl_both:
cluster1: ''
cluster2: ''

kafka_configs: "{{ cl_both if (use_all | bool) else cl_only2 }}"
```

Также существует возможность шаблонизации объекта с помощью Jinja. Это позволяет гибко настраивать список кластеров Kafka, на которые требуется произвести развертывание конфигурации. Для использования шаблонизации необходимо использовать переменную, например `use_all`, она должна принимать значения `true`/`false`.
Данную переменную можно заполнять в `distrib.yml` или в `_global.kafka.conf`. Пример заполнения переменной `kafka_configs` при шаблонизации:

```yaml
use_all: true

cl_only2:
cluster2: ''

cl_both:
cluster1: ''
cluster2: ''

kafka_configs: "{{ cl_both if (use_all | bool) else cl_only2 }}"
```

### Заполнение globalInventory

В группе брокеров KAFKA в globalInventory необходимо обязательно указать параметр `listener_port` 
(должен быть равен порту listeners в Kafka, обычно `9092` или `9093`). 

Пример заполнения `globalInventory`:

```yaml
[unified_cluster:vars]
listener_port=9092
mtls_mode=true
ansible_user="{{ kafka_user }}"
ansible_ssh_pass="{{ kafka_ssh_pass }}"
# Или ключ ansible_ssh_private_key_file="{{ xxxx_ssh_cred }}"
 
[unified_cluster]
XX.XX.XXX.XXX
YY.YY.YYY.YYY
ZZ.ZZ.ZZZ.ZZZ
```

:::{note}
Опционально, можно задать режим работы Jenkins job (с поддержкой mTLS или без
нее), через параметр `mtls_mode`. Если не указать данный параметр
в `globalInventory`, то будет взят одноименный параметр из **common** среды (файл 
**_kafka_common.conf.yml_**).
:::

### Дополнительная информация при разворачивании топиков с `mtls_mode=true`

+ Kafka должны быть без **SASL**.
+ Используются Jenkins credentials, заданные в **_environment.json_**:

  + `"gatewayClientCer": "gateway_client_cer"`,
  + `"gatewayClientKey": "gateway_client_key"`,
  + `"gatewayClientKeystore": "gateway_client_keystore"`

+ Указанные credentials в Jenkins:

    + Уже используются DevOps в Deploy job для, как минимум,
        импорта параметров приложения;
    + Должны иметь тип **Secret File**;
    + `gatewayClientCer` – клиентский сертификат в `base64` под которым
        будут выполняться DevOps команды на Kafka; 
    + `gateway_client_key` – ключ клиентского сертификата (не должен быть закрыт паролем); 
    + `gatewayClientKeystore` – цепочка клиентских сертификатов в
        `base64`, где первыми в самом верху указан сертификат центра, непосредственно
        выдавшего клиентский сертификат, а в самом низу – сертификат
        корневого центра сертификации
+ Табличка с необходимыми на Kafka правами, для работы DOT в виде команд:

    + `/opt/Apache/kafka/bin/kafka-acls --add --allow-principal`
        `"User:DN_клиентского_сертификата_без_пробелов"`
        ``--authorizer-properties zookeeper.connect=\`hostname -f\`:port``
        `--topic '\*' --operation Read +`
    + `/opt/Apache/kafka/bin/kafka-acls --add --allow-principal`
        `"User:DN_клиентского_сертификата_без_пробелов"`
        ``--authorizer-properties zookeeper.connect=\`hostname -f\`:port``
        `--cluster --operation Alter`
    + `/opt/Apache/kafka/bin/kafka-acls --add --allow-principal`
        `"User:DN_клиентского_сертификата_без_пробелов"`
        ``--authorizer-properties zookeeper.connect=\`hostname -f\`:port``
        `--cluster --operation Create`
