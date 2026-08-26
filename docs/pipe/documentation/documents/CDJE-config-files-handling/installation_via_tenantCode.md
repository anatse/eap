# Указание дополнительных переменных в конфигурациях Security job для гибкой шаблонизации multiClusters.json

С помощью этой функциональности для механик удаления ресурсов/обновления сертификатов/проверки сертификатов/рестарта ресурсов 
можно задать дополнительный набор переменных, который будет использован для шаблонизации и создания multiClusters.json для
конкретного проекта.

Функциональность доступна с версии 1.7 продукта Platform V DevOps Tools (DOT).

## Примеры настроек

Для того чтобы была возможность использовать дополнительные переменные для проекта, необходимо указать
`variableName` для конкретной операции конфигурации.

То есть, если в multiClusters.json в каком-либо контексте используется переменная `checkIfThisIsEnabled`, то, для того чтобы
передать эту переменную только для конкретной механики удаления ресусрсов, необходимо сделать следующее:

1) Задаем в multiClusters.json для кластера skolkovo API в виде формулы

        "skolkovo": {
            "clusterApi": "{% if checkIfThisIsEnabled is defined and checkIfThisIsEnabled == enabled %}cluster1{% else %}cluster2{% endif %}",
            ....

2) Задаем в файле openshift_del_res.conf для проекта some-openshift-project дополнительную переменную `variableName`


      openshift_del_res.project.some-openshift-project.cluster=skolkovo
      openshift_del_res.project.some-openshift-project.projects=some-openshift-project
      openshift_del_res.project.some-openshift-project.variableName.checkIfThisIsEnabled=enabled <----- Указание дополнительной переменной

То есть для проекта openshift_del_res.project.some-openshift-project, в котором указывается, какой кластер и пространство имен использовать,
API кластера будет равно `cluster1` в случае если `checkIfThisIsEnabled` равен `enabled` и cluster2 в остальных других случаях.

Таким образом, через задания дополнительных переменных есть возможность настройки параметров файла multiClusters.json в разрезе проектов.

## Примеры для файлов конфигураций

### Удаление ресурсов из OpenShift

openshift_del_res.conf

      openshift_del_res.project.some-openshift-project.cluster=skolkovo
      openshift_del_res.project.some-openshift-project.projects=some-openshift-project
      openshift_del_res.project.some-openshift-project.variableName.checkIfThisIsEnabled=enabled

      openshift_del_res.project.some-openshift-project.cluster=skolkovo
      openshift_del_res.project.some-openshift-project.projects=some-openshift-project2

### Обновление сертификатов

openshift_update_certs.conf

      ose.update.mq.secret.11=megacod:some-openshift-project:ansible/files/UfsGroupMQ1.jks
      ose.update.mq.secret.11.variableName.secTenantCode=CORE

      ose.update.istio.ingress.secret.cert.8=megacod:some-openshift-project:ansible/files/ssl/HTTPS.jks:wasmmv:ssl.istio.keyStore.ingress.password
      ose.update.istio.ingress.secret.rootcert.8=megacod:some-openshift-project:ansible/files/ssl/HTTPS.jks:root:ssl.istio.keyStore.ingress.password
      ose.update.istio.ingress.secret.cert.8.variableName.secTenantCode=CORE

### Проверка сертификатов

openshift_certs_check.conf

      ose.check.cert.7=skolkovo:some-openshift-project:mq.jks:ssl.ose.keyStore.mq.password
      ose.check.cert.7.variableName.secTenantCode=CORE

### Администрирование ресурсов

openshift_restart_res.conf

      ose.administration.stop.1=megacod:some-openshift-project:dpl-must-delete
      ose.administration.stop.1.variableName.secTenantCode=CORE
