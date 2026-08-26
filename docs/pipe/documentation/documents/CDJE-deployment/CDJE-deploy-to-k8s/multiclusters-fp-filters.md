# Настройка и управление фильтрацией кластеров из файла multiClusters.json в UI Jenkins

Компонент CDJE позволяет фильтровать кластеры из **multiClusters.json** в интерфейсе Jenkins job
в зависимости от выбранного приложения. Настройки для формирования списка кластеров задаются
в **subsystems.json** в описании приложения.

Фильтрация осуществляется двумя способами:
- [по конкретным идентификаторам кластеров](#фильтрация-кластеров-по-конкретным-идентификаторам);
- [по идентификаторам кластеров, логически объединенных в группы](#фильтрация-кластеров-по-логическим-группам).

## Фильтрация кластеров по конкретным идентификаторам

Для фильтрации кластеров по конкретным идентификаторам из **multiClusters.json** необходимо в описание
приложения в файле **subsystems.json** добавить параметр `infraFilter`.
В этом параметре указываются имена кластеров из объекта `datacenters` файла **multiClusters.json**,
по которым будет происходить фильтрация. Имена кластеров, указываемые в параметре `infraFilter`,
должны соответствовать ключам из объекта `datacenters` в файле **multiClusters.json**.

### Пример

В **multiClusters.json** задаются идентификаторы кластеров:

```json
{
"datacenters": {
    "cluster1": {
        "openshiftCluster": "https://api.<host-name>:<port>", // адрес Kubernetes/OpenShift-кластера №1
        "openshiftProjectName": "<project-name-cluster1>"     // имя проекта в Kubernetes/OpenShift-кластере №1
    },
    "cluster2": {
        "openshiftCluster": "https://api.<host-name>:<port>", // адрес Kubernetes/OpenShift-кластера №2
        "openshiftProjectName": "<project-name-cluster2>"     // имя проекта в Kubernetes/OpenShift-кластере №2
    },
    "cluster3": {
        "openshiftCluster": "https://api.<host-name>:<port>", // адрес Kubernetes/OpenShift-кластера №3
        "openshiftProjectName": "<project-name-cluster2>"     // имя проекта в Kubernetes/OpenShift-кластере №3
    }  
}
}
```

В **subsystems.json** в описание приложений добавляется параметр `infraFilter`:

```json
{
  "FP1": {
    "infraFilter": ["cluster1"],
    /* ... */
  },
  "FP2": {
    "infraFilter": ["cluster2", "cluster3"],
    /* ... */
  }
 /* ... */
}
```

В интерфейсе Jenkins job при выборе приложения `FP1` в параметре **OSE_CLUSTERS** список кластеров
будет отфильтрован по значениям из параметра `infraFilter`:

![FP1](resources/image.png)

При выборе `FP2`:

![FP2](resources/image-1.png)

В результате в UI Jenkins будет выведено сообщение о том, что список кластеров отфильтрован
для конкретного приложения по параметрам, заданным в настройках Deploy job.

## Фильтрация кластеров по логическим группам

Для фильтрации по идентификаторам, которым соответствует описание кластеров, логически объединенных в групп,
необходимо в описание приложения в файле **subsystems.json** добавить параметр `infraGroupsFilter`.
В этом параметре нужно указать имена (алиас) групп, которые описаны в объекте `infraGroups` в файле **environment.json**
или **multiClusters.json** и содержат список идентификаторов кластеров из объекта `datacenters`.

### Пример

В **multiClusters.json** задаются идентификаторы кластеров:

```json
{
"datacenters": {
    "cluster1": {
        "openshiftCluster": "https://api.<host-name>:<port>", // адрес Kubernetes/OpenShift-кластера №1
        "openshiftProjectName": "<project-name-cluster1>"     // имя проекта в Kubernetes/OpenShift-кластере №1
    },
    "cluster2": {
        "openshiftCluster": "https://api.<host-name>:<port>", // адрес Kubernetes/OpenShift-кластера №2
        "openshiftProjectName": "<project-name-cluster1>"     // имя проекта в Kubernetes/OpenShift-кластере №2
    },
    "cluster3": {
        "openshiftCluster": "https://api.<host-name>:<port>", // адрес Kubernetes/OpenShift-кластера №3
        "openshiftProjectName": "<project-name-cluster1>"     // имя проекта в Kubernetes/OpenShift-кластере №3
    }  
}
}
```

В **environment.json** в объект `infraGroups` добавляются группы кластеров:

```json
{
 "infraGroups": {
   "GroupClusters1": ["cluster1"],
   "GroupClusters2": ["cluster2", "cluster3"]
 },
/* ... */
}
```

В **subsystems.json** в описание приложений добавляется параметр `infraGroupsFilter`:

```json
{
  "FP1": {
    "infraGroupsFilter": ["GroupClusters1"],
    /* ... */
  },
  "FP2": {
    "infraGroupsFilter": ["GroupClusters2"],
    /* ... */
  },
  "FP3": {
    "infraGroupsFilter": ["GroupClusters1","GroupClusters2"],
    /* ... */
  }   
/* ... */
}
```

В интерфейсе Jenkins job при выборе приложения `FP1` в параметре **OSE_CLUSTERS** будет отфильтрован
список по кластерам из соответствующей группы, указанной в `infraGroupsFilter`:

![FP1](resources/infraGroupFilterFP1.png)

При выборе `FP2`:

![FP2](resources/infraGroupFilterFP2.png)

В результате в UI Jenkins будет выведено сообщение о том, что список кластеров отфильтрован
для конкретного приложения по параметрам, заданным в настройках Deploy job.

## Особенности функциональности

Параметры `infraFilter` и `infraGroupsFilter` являются опциональными. Для сохранения обратной совместимости,
в случае отсутствия данных параметров в **subsystems.json**, фильтрация кластеров в UI Jenkins
для **Deploy job** не производится.

Значения параметров `infraFilter` и `infraGroupsFilter` не суммируются. В случае, если пользователь
указал оба параметра, приоритетным считается `infraFilter`, следовательно фильтрация будет производиться по значениям из него.

Если параметры `infraFilter`/`infraGroupsFilter` заданы, но содержат пустой массив или кластеры/группы,
которые не были определены, то по итогам фильтрации пользователю в интерфейсе Jenkins job будет отображаться
пустое содержимое поля **OSE_CLUSTERS**.

Базовая логика работы в зависимости от выбранных параметров развертывания:

- Если выбран один или несколько кластеров из списка, то установка в Kubernetes/OpenShift будет
  производиться только на данные кластеры;
- Если не выбран ни один кластер из списка, то установка в Kubernetes/OpenShift будет производиться
  на все доступные в UI Jenkins для **Deploy job** кластеры, отфильтрованные для конкретного приложения;
- Для выгрузки конфигураций на шлюзы используется полный набор кластеров из UI Jenkins для **Deploy job**,
  отфильтрованный и доступный для установки конкретного приложения. 

Для типов развертывания `установка в Kubernetes/OpenShift с покластерной выгрузкой в Реестр сервисов/APIM`,
`плавная раскатка в Kubernetes/OpenShift с параметрами только выбранных кластеров`, `плавная раскатка
в Kubernetes/OpenShift без выгрузки в реестр сервисов с параметрами только выбранных кластеров` действует исключение:

- Для выгрузки конфигураций на шлюзы используется только тот набор кластеров из **multiClusters.json**,
  который был выбран в **OSE_CLUSTERS**;
- Если не был выбран ни один кластер, то будет выгружен полный список кластеров из UI Jenkins для **Deploy job**,
  отфильтрованный и доступный для установки конкретного приложения;
- В случае отсутствия параметров для фильтрации логика работы с кластерами в разных типах развертывания не меняется.
