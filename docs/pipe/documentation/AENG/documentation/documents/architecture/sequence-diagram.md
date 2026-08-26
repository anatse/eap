# Диаграммы последовательностей

```{uml}
@startuml

title Разработка сценария

skinparam actorStyle awesome

actor "Команда solution" as provider
participant Bitbucket as B

provider -> B: Написание и отладка сценария и конфигурации

@enduml
```

```{uml}
@startuml

title Настройка параметров

skinparam actorStyle awesome

actor "Оператор" as operator
participant Bitbucket as B

operator -> B: Изменение конфигурации

@enduml
```

```{uml}
@startuml

title Исполнение сценария

skinparam actorStyle awesome

actor "Администратор" as customer
participant Jenkins as J
participant "Nexus" as N

customer -> J: Запуск Jenkins job

J -> N: Загрузка

@enduml
```

```{uml}
@startuml
title Мониторинг результатов

skinparam actorStyle awesome

actor "Оператор" as operator
actor "Команда solution" as provider
participant Bitbucket as B
participant Jenkins as J
actor "Администратор" as customer

operator -> J: Просмотр лога развертывания
operator -> provider: Запрос помощи в 3-й линии поддержки
provider -> J: Просмотр лога развертывания
provider -> customer: Сообщает причину ошибки

@enduml
```
