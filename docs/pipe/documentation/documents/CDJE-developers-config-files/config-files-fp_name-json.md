# Заполнение файла <fp_name>.json

В разделе приведены пояснения к заполнению файла конфигурации <fp_name>.json по [шаблону](./resources/fp_name.json).

## Заполнение файла <fp_name>.json

| Название параметра           | Описание параметра                                                                                                                                                                                                 |
| ---------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `wmqcf`                      | Фабрики соединений очереди <br> (`Resources` → `JMS` → `Queue connection factories`)                                                                                                                               |
| `WMQActivationSpec`          | Активация поддержки J2C спецификаций для JMS ресурсов <br> (`Resources` → `JMS` → `Activation specifications`)                                                                                                     |
| `wm`                         | Создание диспетчера пула потоков <br> (`Resources` → `Asynchronous beans` → `Work managers`)                                                                                                                       |
| `VariableSubstitutionEntry`  | Переменные WebSphere <br> (`Environment` → `WebSphere variables`)                                                                                                                                                  |
| `snsb`                       | Привязки пространства имен <br> (`Environment` → `Naming` → `Name space bindings`)                                                                                                                                 |
| `SessionManagerSettings`     | Управление сеансом <br> (`Application servers` → `server1` → `Session management`)                                                                                                                                 |
| `scheduler`                  | Планировщики <br> (`Resources` → `Schedulers`)                                                                                                                                                                     |
| `objectCache`                | Экземпляры объектов кеша <br> (`Resources` → `Cache instances` → `Object cache instances`)                                                                                                                         |
| `mqQueue`                    | Очереди <br> (`Resources` → `JMS` → `Queues`)                                                                                                                                                                      |
| `mailSession`                | Сеансы почты <br> (`Resources` → `Mail` > `Mail Sessions`)                                                                                                                                                         |
| `jdbcProvider`               | Комплексы связи JDBC <br> (`Resources` → `JDBC` → `JDBC providers`)                                                                                                                                                |
| `HTTPLoggingSettings`        | Настройка логирования доступа NCSA и ошибок HTTP <br> (`Application servers` → `server1` → `NCSA access and HTTP error logging`)                                                                                   |
| `HTTPInboundChannelSettings` | Настройка логирования транспортных цепочек веб-контейнера <br> (`Application servers` → `server1` → `Web Container` → `Web container transport chains` → `HttpQueueInboundDefaultSecure` → `HTTP inbound channel`) |
| `dataSource`                 | Источники данных <br> (`Resources` → `JDBC` → `Data sources`)                                                                                                                                                      |

### Конфигурация комплексов связи JDBC

Заполняется часть шаблона, ниже комментария "Комплексы связи JDBC", пример:

```
# Комплексы связи JDBC 
# -------------------------------------------------- 
# Обязательные атрибуты: 
# type - Тип объекта
# parent - Имя 
# order - Имя класса реализации 
# Дополнительные атрибуты:
# providerType, isolatedClassLoader, description, xa, classpath, name, implementationClassName, jdbcDriverPath

"jdbcProvider_Oracle": {
    "type": "jdbcProvider",
    "parent": "_master_jdbc.master_jdbcProvider",
    "order": 1
  },
  "jdbcProvider_postgreSQL": {
    "type": "jdbcProvider",
    "parent": "_master_jdbc.master_jdbcProvider_postgreSQL",
    "order": 2
  },
  "jdbcProvider_SQL": {
    "type": "jdbcProvider",
    "parent": "_master_jdbc.master_jdbcProvider",
    "order": 3,
    "name": "Microsoft SQL Server JDBC Driver",
    "implementationClassName": "com.microsoft.sqlserver.jdbc.SQLServerConnectionPoolDataSource",
    "providerType": "Microsoft SQL Server JDBC Driver",
    "xa": "true",
    "isolatedClassLoader": "true",
    "jdbcDriverPath": "${microsoft.jdbcDriverPath}",
    "classpath": "${!MICROSOFT_JDBC_DRIVER_PATH}/${global.microsoft.jar}",
    "description": "Microsoft SQL Server JDBC Driver"
  },
```

В административной консоли IBM Websphere ресурсы `JDBC providers` настраиваются в пункте меню:
`Resources` → `JDBC` → `JDBC providers`.

Пример настройки:

![](./resources/1.png)

### Источники данных (Data sources)

Заполняется часть шаблона, ниже комментария "Источники данных", пример:

```
# Источники данных
# --------------------------------------------------
# Обязательные атрибуты:
# type                    	- Тип объекта
# parent                  	- Имя источника родительского класса
# order					  	- Порядок создания объекта на WebSphere
# item_name				  	- Имя, по которому строится соотвествие с fp_name.config
# name					  	- Имя
# jndiName                	- Имя JNDI
# jdbc						- Провайдер
# Дополнительные атрибуты:
# datasourceHelperClassname, statementCacheSize, url, preTestSQLString, validateNewConnection, validateNewConnectionRetryCount, validateNewConnectionRetryInterval, loginTimeout, alias, userId, password, maxConnections, minConnections, testConnectionInterval, testConnection, connectionTimeout, purgePolicy, surgeThreshold, surgeCreationInterval, description, CMP, xa, reapTime, unusedTimeout, agedTimeout, stuckTimerTime, stuckTime, stuckThreshold

"ds_UFEDB":{
"type":"dataSource",
"parent":"_master_jdbc.master_datasource",
"order":2,
"item_name":"UFEDB",
"name":"UFEDB",
"jndiName":"jdbc/UFEDB",
"jdbc":"jdbcProvider_Oracle"
},
"ds_PostgreSQL": {
"type": "SQLdataSource",
"parent": "_master_jdbc.master_SQLdatasource",
"order": 4,
"item_name": "PostgreSQL",
"name": "PostgreSQL",
"jndiName": "jdbc/PostgreSQL",
"jdbc": "jdbcProvider_postgreSQL",
"CMP": "true"
},
"ds_msSqlDataSource": {
"type": "SQLdataSource",
"parent": "_master_jdbc.master_SQLdatasource",
"order": 5,
"item_name": "msssql",
"name": "msssql",
"jndiName": "jdbc/msssql",
"jdbc": "jdbcProvider_SQL",
"CMP": "true",
"description": "",
"contManAuthAlias": "true"
},
```

В административной консоли IBM Websphere ресурсы `Data sources` настраиваются в пункте меню:
`Resources` → `JDBC` → `Data sources`.

Пример настройки:

![](./resources/2.png)

### Конфигурация JMS (Фабрики соединений очереди)

Заполняется часть шаблона, ниже комментария "Фабрики соединений очереди", пример: 

```
# Фабрики соединений очереди
# --------------------------------------------------
# Обязательные атрибуты:
# type                    	- Тип объекта
# parent                  	- Имя источника родительского класса
# order					  	- Порядок создания объекта на WebSphere
# item_name				  	- Имя элемента
# name					  	- Имя
# jndiName                	- Имя JNDI
# Дополнительные атрибуты:
# cfType, wmqTransportType, qmgrName, qmgrHostname, qmgrPortNumber, qmgrSvrconnChannel, agedTimeout, reapTime, connectionTimeout, sess.connectionTimeout, maxConnections, minConnections, sess.maxConnections, purgePolicy, clientReconnectOptions, clientReconnectTimeout, failIfQuiescing, description, numberOfSharedPoolPartitions, stuckTime, numberOfFreePoolPartitions, surgeCreationInterval, stuckTimerTime, stuckThreshold, freePoolDistributionTableSize, surgeThreshold


"wmqcf_auditConnectionFactory":{
		"type":"wmqcf",
		"parent":"_master_jms.master_WMQCF",
		"order":101,
		"item_name":"credit_card.wmqcf.auditConnectionFactory",
		"name":"auditCF",
		"jndiName":"jms/audit/connectionFactory/auditCF"
}
```

В административной консоли IBM Websphere ресурсы `Queue connection factories` настраиваются в пункте меню:
`Resources` → `JMS` → `Queue connection factories`.

Пример настройки:

![](./resources/3.png)

### Настройка очередей MQ

Заполняется часть шаблона, ниже комментария "Очереди", пример:

```
# Очереди
# --------------------------------------------------
# Обязательные атрибуты:
# type                    	- Тип объекта
# parent                  	- Имя источника родительского класса
# order					  	- Порядок создания объекта на WebSphere
# item_name				  	- Имя элемента
# name					  	- Имя
# jndiName                	- Имя JNDI
# Дополнительные атрибуты:
# baseQueueName, readAhead, sendAsync, persistence, description


"mqQueue_auditInQueue":{
"type":"mqQueue",
"order":112,
"parent":"_master_jms.master_mqQueue",
"item_name":"credit_card.queue.auditInQueue",
"name":"auditInQueue",
"jndiName":"jms/audit/queue/auditIn",
}
```

В административной консоли IBM Websphere `Queues` настраивается в пункте меню:
`Resources` → `JMS` → `Queues`.

Пример настройки:

![](./resources/4.png)

### Настройка привязок пространства имен (Name space bindings)

Заполняется часть шаблона, ниже комментария "Привязки пространства имен", пример:

```
# Привязки пространства имен
# -------------------------------
# Обязательные атрибуты:
# type                    	- Тип объекта
# parent                  	- Имя источника родительского класса
# order					  	- Порядок создания объекта на WebSphere
# name					  	- Имя
# Дополнительные атрибуты:

#  stringToBind, nameInNameSpace


"snsb_baseUrl":{
"type":"snsb",
"order":201,
"parent":"_master_resources.master_snsb",
"name":"params_baseUrl",
"stringToBind":"${credit_card.snsb.baseUrl.stringToBind}",
"nameInNameSpace":"params/baseUrl"
},
```

Параметры конфигурации, описанные в этом шаблоне, создают привязки пространства имен для области видимости.

В административной консоли IBM Websphere `Name space bindings` настраивается в пункте меню:
`Environment` → `Naming` → `Name space bindings`.

![](./resources/5.png)
