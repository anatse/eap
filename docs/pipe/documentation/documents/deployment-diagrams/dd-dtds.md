# Развертывание компонента Delivery Tools (DTDS)

## Назначение

В документе представлен вариант развертывания компонента Delivery Tools (DTDS).

## Диаграмма развертывания

```{uml}
@startuml

left to right direction


node "Jenkins" {
component "Jenkins job"
}

node "Bitbucket" {
component "Git-репозиторий библиотек"
}

node "Nexus" {
agent "Дистрибутив приложения"
agent "Документация"
}



Jenkins --> Nexus: HTTPS
Jenkins --> Bitbucket: SSH


@enduml
```