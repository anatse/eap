# Заполнение конфигурационных файлов MQ

Потребителями конфигурационных файлов по MQ являются две роли Ansible-скриптов — wmq-config и wmq-update-fp.

## Для администраторов сред

**wmq-config** — роль предназначена для создания менеджеров MQ как для Single-конфигураций, так и для кластерного режима (внутриблочного и межблочного).
Роль включает в себя функциональные блоки соответствии с типом (обычный менеджер, менеджер репозитория кластера, обычный менеджер кластера):
создание менеджера, формирование запроса для сертификата, импорт сертификата в хранилище ssl, копирование хранилища в каталог и рестарт менеджера.
Менеджеры кластера так же имеют признак типа кластера (внутриблочный или межблочный).

Для настройки данной роли используется конфигурационный файл [mq.json](config-files-mq-json.md).
Он поставляется в составе дистрибутива common и настраивается на каждой среде администраторами.

**_Местоположение в репозитории среды:  <имя репозитория>/ansible/mq.json._**


Для использования данной роли необходимо выбрать блок **"Настройка WebSphere MQ"** в Secure job. 

***

_Для тестовых стендов и стенов разработки есть возможность отключить проверку на существование moint points при создании MQ менеджеров._

_Для этого необходимо в файле common.conf.yml добавить в секцию Конфигурация MQ сервера:_

_**wmq_stend_id: "TEST"**_

***

### Некластерный и кластерный режим внешнего взаимодействия (OUT)

Для корректной работы роли wmq-update-fp для некластерного и кластерного режима внешнего взаимодействия (OUT) необходимо выполнение предварительных шагов.
В данных режимах производится создание пользователей ОС задаваемых разработчиками приложений и предоставление прав доступа на создаваемые объекты MQ.

На каждом MQ сервере стенда, где предполагается создание менеджеров для использования в данных режимах:
- положить приложенный файл в `/etc/mqaddusr.sh`;
- выполнить команду `sudo chmod +x /etc/mqaddusr.sh`;
- прописать в `sudoers mqm ALL=NOPASSWD: /etc/mqaddusr.sh`.

***

### Использование опций WMQ_STOP_MQM, WMQ_START_MQM

Для запуска и остановки менеджеров очередей (WMQ_STOP_MQM, WMQ_START_MQM) необходимо заполнить конфигурационный файл /ansible/mq/restart.conf.json.

#### Правила валидации конфигурационного файла

Во время работы опции WMQ_CONFIG_MODIFY конфигурационный файл restart.conf.json будет автоматически провалидирован.

Валидация будет применена к объекту, только если значение поля `active=on`.

Валидация отлавливает ряд ошибок и приводит к следующему результату:
1. Если конфигурационный файл нарушает синтаксис JSON, сценарий (playbook) будет остановлен;
2. Если объекты конфигурационного файла содержат имя хоста, которого нет в списке хостов сценария (playbook), сценарий (playbook) будет остановлен; 
3. Если объекты конфигурационного файла содержат несуществующее имя менеджера, сценарий (playbook) будет остановлен.

Каждому менеджеру соответствует JSON-объект со следующими параметрами (все параметры обязательны):
- `mqmName` — имя менеджера очередей;
- `hosthame` — имя Linux-сервера согласно Ansible inventory;
- `active` — доступные значения: `on/off`. При значении `off` сценарии (playbooks) WMQ_STOP_MQM и WMQ_START_MQM будут игнорировать данный менеджер и наоборот.


:::{warning}
У каждого JSON-объекта есть имя. Необходимо следить, чтобы они не совпадали.
:::

Если у двух объектов будут совпадать имена, работать функциональность будет некорректно. Пример:

```json
{
  "m1": {
    "mqmName": "testQueue",
    "hosthame": "<...>",
    "active": "on"
  },
  "m2": {
    "mqmName": "testQueue",
    "hosthame": "<...>",
    "active": "on"
  },
  "m3": {
    "mqmName": "testQueue2",
    "hosthame": "<...>",
    "active": "off"
  },
  "m3": {
    "mqmName": "testQueue2",
    "hosthame": "<...>",
    "active": "off"
  }
}
```

### Использование опции WMQ_CONFIG_MODIFY

Опция предназначена для изменения параметров существующих менеджеров очередей и удаленных очередей, серверных каналов.

Для изменения параметров имеющихся менеджеров очередей, очередей, каналов (WMQ_CONFIG_MODIFY) необходимо заполнить конфигурационный файл /ansible/mq/mq_modify.json.

Конфигурационный файл имеет три секции по типу объектов, при этом саму секцию удалять нельзя:
- `queuesManagers` — менеджеры очередей;
- `queues` — очереди;
- `channels` — каналы.

#### Правила валидации конфигурационного файла

Во время работы опции WMQ_CONFIG_MODIFY конфигурационный файл **mq_modify.json** будет автоматически провалидирован.

Валидация будет применена к объекту только если значение поля `status=on`.

Валидация отлавливает ряд ошибок и приводит к следующему результату:
1. Если конфигурационный файл нарушает синтаксис JSON, сценарий (playbook) будет остановлен; 
2. Если объекты конфигурационного файла содержат имя хоста, которого нет в списке хостов сценария (playbook), сценарий (playbook) будет остановлен; 
3. Если объекты конфигурационного файла содержат несуществующее имя менеджера, сценарий (playbook) будет остановлен; 
4. Если объекты конфигурационного файла содержат имена менеджеров, которые находятся в состоянии `Ended`, сценарий (playbook) будет остановлен;

Валидация не отлавливает ошибки связанные с некорректными названиями или значениями изменяемых параметров. Например `"MAXMSGS": 1234567` вместо `"MAXMSGL": 1234567`.
Ошибки такого рода будут обработаны MQSC-оболочкой и будут выведены в общий лог сценария (playbook). При этом, если возникла такая ошибка на одном из хостов,
то сценарий (playbook) прекратит исполнение на нем, но будет продолжать работу на других хостах.

##### Секция queuesManagers

Обязательные параметры:
- `status` — доступные значения: `on/off` (при значении `off` сценарий (playbook) WMQ_CONFIG_MODIFY будет игнорировать данный менеджер);
- `host` — имя Linux-сервера согласно Ansible inventory;
- `queuesManagerName` — имя менеджера очередей.

Параметры изменения менеджера (опциональные):
- `LogPrimaryFiles`, расположение:
  - MQExplorer → контекстное меню менеджера → Properties → Log;
  - в qm.ini файле в /mqha/data/TEST_MQM/data/qmgrs/TEST_MQM;
- `LogSecondaryFiles`, расположение:
  - MQExplorer → контекстное меню менеджера → Properties → Log;
  - в qm.ini файле в /mqha/data/TEST_MQM/data/qmgrs/TEST_MQM;
- `MaxChannels`, расположение:
  - MQExplorer → контекстное меню менеджера → Properties → Channels;
  - в qm.ini файле в /mqha/data/TEST_MQM/data/qmgrs/TEST_MQM;
- все параметры команды ALTER QMGR.

Пример заполнения секции:

```json
{
   "queuesManagers": [
     {
       "status": "on",
       "host": "<...>",
       "queuesManagerName": "TEST_MQM",
       "LogPrimaryFiles": 7,
       "LogSecondaryFiles": 9,
       "MaxChannels": 777,
       "MAXMSGL": 1234567
     },
     {
       "status": "on",
       "host": "<...>",
       "queuesManagerName": "TEST_MQM",
       "MaxChannels": 123,
       "CHADEV": "DISABLED",
       "MAXMSGL": 7654321,
       "DEADQ": "TestString"
     },
     {
       "status": "off",
       "host": "<...>",
       "queuesManagerName": "TEST_MQM_2",
       "MaxChannels": 777,
       "MAXMSGL": 1234567
     },
     {
       "status": "on",
       "host": "<...>",
       "queuesManagerName": "TEST_MQM_2",
       "LogSecondaryFiles": 5,
       "DEADQ": "TestingString_2",
       "MAXMSGL": 7777777
     }
   ],
   "queues": [
  ],
   "channels": [
 
   ]
 }
```

##### Секция queues

Обязательные параметры:
- `status` — доступные значения: `on/off` (при значении `off` сценарий (playbook) WMQ_CONFIG_MODIFY будет игнорировать данный менеджер);
- `host` — имя Linux-сервера согласно Ansible inventory;
- `queuesManagerName` — имя менеджера очередей;
- `queueType` — тип очереди, доступные значения: `QLOCAL`/`QREMOTE`; 
- `queueName` — имя очереди.

Параметры изменения очереди (опциональные):
- все параметры команды `ALTER QLOCAL` или `ALTER QREMOTE` в зависимости от типа очереди.

Пример заполнения секции:

```json
{
  "queuesManagers": [
  ],
  "queues": [
    {
      "status": "on",
      "host": "<...>",
      "queuesManagerName": "TEST_MQM",
      "queueType": "QLOCAL",
      "queueName": "LOCAL_TEST_Q",
      "MAXDEPTH": 100777,
      "PUT": "DISABLED"
    },
    {
      "status": "on",
      "host": "<...>",
      "queuesManagerName": "TEST_MQM",
      "queueType": "QLOCAL",
      "queueName": "LOCAL_TEST_Q",
      "QDPLOEV": "DISABLED",
      "TRIGDATA": "TestData"
    },
    {
      "status": "off",
      "host": "<...>",
      "queuesManagerName": "TEST_MQM_2",
      "queueType": "QLOCAL",
      "queueName": "LOCAL_TEST_Q",
      "DEFPSIST": "NO",
      "TRIGDATA": "TestData"
    },
    {
      "status": "on",
      "host": "<...>",
      "queuesManagerName": "TEST_MQM_2",
      "queueType": "QLOCAL",
      "queueName": "LOCAL_TEST_Q",
      "MAXDEPTH": 100772,
      "DEFPSIST": "NO"
    },
    {
      "status": "on",
      "host": "<...>",
      "queuesManagerName": "TEST_MQM",
      "queueType": "QLOCAL",
      "queueName": "LOCAL_TEST_Q_2",
      "MAXDEPTH": 100772,
      "TRIGDATA": "TestData"
    }
  ],
  "channels": [

  ]
}
```

##### Секция channels

Обязательные параметры:
- `status` — доступные значения: `on/off` (при значении `off` сценарий (playbook) WMQ_CONFIG_MODIFY будет игнорировать данный менеджер);
- `host` — имя Linux-сервера согласно Ansible inventory;
- `queuesManagerName` — имя менеджера очередей;
- `channelName` — имя канала;
- `CHLTYPE` — тип канала (поддерживается только значение SVRCONN).

Параметры изменения канала (опциональные)
- все параметры команды `ALTER CHANNEL`.

Пример заполнения секции:

```json
{
   "queuesManagers": [
   ],
   "queues": [
      ],
   "channels": [
 {
       "status": "on",
       "host": "<...>",
       "queuesManagerName": "TEST_MQM",
       "channelName": "TEST_CH",
       "CHLTYPE": "SVRCONN",
       "MAXINST": 100777,
       "DESCR": "TestString"
     },
     {
       "status": "on",
       "host": "<...>",
       "queuesManagerName": "TEST_MQM",
       "channelName": "TEST_CH",
       "CHLTYPE": "SVRCONN",
       "MAXINST": 100333,
       "SSLCAUTH": "Optional"
     },
     {
       "status": "off",
       "host": "<...>",
       "queuesManagerName": "TEST_MQM_2",
       "channelName": "TEST_CH",
       "CHLTYPE": "SVRCONN",
       "MAXINST": 100777,
       "SSLCAUTH": "Optional"
     },
     {
       "status": "on",
       "host": "<...>",
       "queuesManagerName": "TEST_MQM_2",
       "channelName": "TEST_CH",
       "CHLTYPE": "SVRCONN",
       "MAXINST": 100555
     },
     {
       "status": "on",
       "host": "<...>",
       "queuesManagerName": "TEST_MQM",
       "channelName": "TEST_CH_2",
       "CHLTYPE": "SVRCONN",
       "MAXINST": 100888
     }
   ]
 }
```

## Для разработчиков приложений

**wmq-update-fp** — роль предназначена для создания объектов MQ менеджеров (каналов, очередей), канальных пользователей и предоставления им прав на объекты MQ менеджеров.
Роль предназначена для создания объектов менеджеров MQ как для Single-конфигураций и так для кластерного режима.

Для настройки данной роли используются конфигурационные файлы [mq_fp.<fp_name>.json и mq_fp.<fp_name>.conf](config-files-mq-fp.md).  Оба поставляются в составе дистрибутива разработчика (приложения).

Местоположение в дистрибутиве приложения:
- /package/conf/config/definitions/mq_fp.<fp_name>.json;
- /package/conf/config/parameters/mq_fp.<fp_name>.conf.

Для использования данной роли необходимо выбрать блок `Создание/обновление объектов WebSphere MQ` в общей Jenkins job для конкретного приложения.
