# Заполнение websphere.<fp_name>.conf

**websphere.<fp_name>.conf** — это файл конфигурационных параметров приложения, описывающий дополнительные создаваемые объекты IBM WebSphere.

Ниже перечислены обязательные для заполнения параметры. В качестве примера используется приложение с именем <credit_card>:

```properties
group.name=credit_card
websphere.credit_card.cluster=credit_card

# Поблоковое выполнение on|off (в примере приведены ссылки на занчениия по умолчанию в файле websphere.common.conf)
websphere.credit_card.object.threadpool_Default=${websphere.common.object.threadpool_Default}
websphere.credit_card.object.threadpool_ORB.thread.pool=${websphere.common.object.threadpool_ORB.thread.pool}
websphere.credit_card.object.threadpool_WebContainer=${websphere.common.object.threadpool_WebContainer}
websphere.credit_card.object.threadpool_SIBJMSRAThreadPool=${websphere.common.object.threadpool_SIBJMSRAThreadPool}
websphere.credit_card.object.threadpool_WMQJCAResourceAdapter=${websphere.common.object.threadpool_WMQJCAResourceAdapter}

websphere.credit_card.object.sessions=${websphere.common.object.sessions}
websphere.credit_card.object.logFiles=${websphere.common.object.logFiles}
websphere.credit_card.object.jvm=${websphere.common.object.jvm}
websphere.credit_card.object.heapSize=${websphere.common.object.heapSize}
websphere.credit_card.object.enableStartupEJB=${websphere.common.object.enableStartupEJB}
websphere.credit_card.object.verboseModeGarbageCollection=${websphere.common.object.verboseModeGarbageCollection}
websphere.credit_card.object.groupName=${websphere.common.object.groupName}
websphere.credit_card.object.logging=${websphere.common.object.logging}
websphere.credit_card.object.genJVMArgs=${websphere.common.object.genJVMArgs}
websphere.credit_card.object.listenerProps=${websphere.common.object.listenerProps}
websphere.credit_card.object.jvmCustomPropForChain=${websphere.common.object.jvmCustomPropForChain}

# ЭТОТ БЛОК РАБОТАЕТ ТОЛЬКО НА ВКЛЮЧЕННОЙ СФЕРЕ, он включает PMI на серверах
websphere.credit_card.object.pmi=${websphere.common.object.pmi}
```

Выражение типа `${ ... }` — ссылка на значение по умолчанию для параметра в файле **websphere.common.conf**.

Например, `${websphere.common.object.threadpool_Default}`: в **websphere.common.conf** указан `websphere.common.object.threadpool_Default=on`.
Также в этом файле указаны все возможные дополнительные параметры и их значения по умолчанию.
