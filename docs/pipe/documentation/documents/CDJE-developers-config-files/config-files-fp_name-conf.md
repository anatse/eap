# Заполнение <fp_name>.conf

<fp_name>.conf — это файл инструкций приложения, описывающий параметры основных создаваемых объектов IBM WebSphere.

Для приложения (например credit_card) вначале определяется поблоковое выполнение `on|off|disabled` для создаваемых объектов IBM WebSphere, в свою очередь перечисленных в файле [credit_card.json](resources/credit_card.conf). 
В формате `fp_name.object.<название объекта из credit_card.json>=( on | disabled | off )`.  
`on` — выполнится создание объекта;  
`off` — не выполнится, за исключением тех случаев, когда от него зависит другой создаваемый объект;  
`disabled` — не выполнится в любом случае.

Пример:

```properties
# Название приложения (В качестве примера рассмотрим приложение credit_card)

credit_card.cluster=credit_card

#Oracle
credit_card.object.jdbcProvider_Oracle=on
#Кастомный файл драйвера
#custom_jdbc=ojdbc7.jar

credit_card.object.ds_UFEDB=on
credit_card.object.ds_UFSLG=on

#MS SQL
credit_card.object.jdbcProvider_SQL=on
credit_card.object.ds_msSqlDataSource=on

#Postgre
credit_card.object.jdbcProvider_postgreSQL=on
credit_card.object.ds_PostgreSQL=on
credit_card.object.wmqcf_auditConnectionFactory=on
credit_card.object.wmqcf_logConnectionFactory=on
credit_card.object.wmqcf_fsConnectionFactory=on
credit_card.object.wmqcf_kfConnectionFactory=on
# для многоточечного подключения
# в случае необходимости включить необходимое количество фабрик
credit_card.object.wmqcf_notifyConnectionFactory1=on
credit_card.object.wmqcf_notifyConnectionFactory2=disabled
credit_card.object.wmqcf_notifyConnectionFactory3=disabled
credit_card.object.wmqcf_notifyConnectionFactory4=disabled
credit_card.object.wmqcf_notifyConnectionFactory5=disabled
credit_card.object.wmqcf_notifyConnectionFactory6=disabled

credit_card.object.mqQueue_auditInQueue=on
credit_card.object.mqQueue_logInQueue=on
credit_card.object.mqQueue_fsInQueue=on
credit_card.object.mqQueue_fsOutQueue=on
credit_card.object.mqQueue_kfInQueue=on
credit_card.object.mqQueue_kfOutQueue=on
credit_card.object.mqQueue_notificationData=on
credit_card.object.mqQueue_notificationStatus=on
credit_card.object.mqQueue_ufsQueueOut=on

credit_card.object.snsb_baseUrl=on
credit_card.object.snsb_springProfile=on

credit_card.object.wm_credit-cards_srvGetAccountNumByCardNumParallelServicePool=on
```

:::{important}
Наименования JDBC-ресурсов должны соответствовать архитектурным требованиям. Описание параметров JDBC: выражение по типу `${jdbc.maxconn}` — ссылка на значение в файле _global.jdbc.conf.
:::

Пример:

```properties
# ...
jdbc.PostgreSQL.maxconn=${jdbc.maxconn}
jdbc.PostgreSQL.minconn=${jdbc.minconn}
jdbc.PostgreSQL.newconn=${jdbc.newconn}
jdbc.PostgreSQL.newconnRetryCount=${jdbc.newconnRetryCount}
jdbc.PostgreSQL.newconnRetryInterval=${jdbc.newconnRetryInterval}
jdbc.PostgreSQL.testconn=${jdbc.testconn}
jdbc.PostgreSQL.testconnInterval=${jdbc.testconnInterval}
# ...
```

Описание параметров WMQCF: выражение по типу `${global.wmqcf.kshKF.qmgrSvrconnChannel}` — ссылка на значение в файле _global.jdbc.conf.
Соответствие объектов в файле credit_card.json и credit_card.conf происходит по полю "item_name". Пример:

```properties
# ...
devops_test_fp.wmqcf.loggerCF.ssl.enabled=${global.wmqcf.LoggerCF.ssl.enabled}
devops_test_fp.wmqcf.loggerCF.ssl.config=${global.wmqcf.LoggerCF.ssl.config}
# ...
```
